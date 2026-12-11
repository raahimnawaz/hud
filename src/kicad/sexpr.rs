//! A small S-expression reader for KiCad's dialect: atoms, quoted strings
//! with backslash escapes, nested lists. Quoted strings keep a leading `"` so
//! `"1k"` and the bare atom `1k` stay distinguishable.

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Atom(String),
    List(Vec<Node>),
}

#[derive(Debug, PartialEq)]
pub struct SExprError(pub String);

pub fn loads(text: &str) -> Result<Node, SExprError> {
    let chars: Vec<char> = text.chars().collect();
    let mut stack: Vec<Vec<Node>> = vec![];
    let mut root: Option<Node> = None;
    let mut i = 0;
    let n = chars.len();
    while i < n {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        match c {
            '(' => {
                stack.push(vec![]);
                i += 1;
            }
            ')' => {
                let done = stack.pop().ok_or_else(|| SExprError("unbalanced closing paren".into()))?;
                match stack.last_mut() {
                    Some(parent) => parent.push(Node::List(done)),
                    None => root = Some(Node::List(done)),
                }
                i += 1;
            }
            '"' => {
                let start = i;
                i += 1;
                let mut buf = String::from("\"");
                let mut closed = false;
                while i < n {
                    let c = chars[i];
                    if c == '\\' && i + 1 < n {
                        buf.push(match chars[i + 1] {
                            'n' => '\n',
                            't' => '\t',
                            o => o,
                        });
                        i += 2;
                        continue;
                    }
                    i += 1;
                    if c == '"' {
                        closed = true;
                        break;
                    }
                    buf.push(c);
                }
                if !closed {
                    return Err(SExprError(format!("unterminated string at offset {start}")));
                }
                stack.last_mut().ok_or_else(|| SExprError("atom outside any list".into()))?.push(Node::Atom(buf));
            }
            _ => {
                let start = i;
                while i < n && !chars[i].is_whitespace() && chars[i] != '(' && chars[i] != ')' {
                    i += 1;
                }
                let tok: String = chars[start..i].iter().collect();
                stack.last_mut().ok_or_else(|| SExprError("atom outside any list".into()))?.push(Node::Atom(tok));
            }
        }
    }
    if !stack.is_empty() {
        return Err(SExprError("unbalanced opening paren".into()));
    }
    root.ok_or_else(|| SExprError("empty input".into()))
}

pub fn unquote(n: &Node) -> String {
    match n {
        Node::Atom(s) => s.strip_prefix('"').unwrap_or(s).to_string(),
        Node::List(_) => String::new(),
    }
}

pub fn head(n: &Node) -> &str {
    match n {
        Node::List(v) => match v.first() {
            Some(Node::Atom(s)) => s,
            _ => "",
        },
        _ => "",
    }
}

/// Every descendant list whose head is `name`, depth-first.
pub fn find_all<'a>(n: &'a Node, name: &'a str) -> Box<dyn Iterator<Item = &'a Node> + 'a> {
    match n {
        Node::List(v) => {
            let me = if head(n) == name { Some(n) } else { None };
            Box::new(me.into_iter().chain(v.iter().flat_map(move |c| find_all(c, name))))
        }
        _ => Box::new(std::iter::empty()),
    }
}

/// Direct children only.
pub fn children<'a>(n: &'a Node, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
    let items: &[Node] = match n {
        Node::List(v) => v,
        _ => &[],
    };
    items.iter().filter(move |c| matches!(c, Node::List(_)) && head(c) == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Node {
        Node::Atom(s.into())
    }

    #[test]
    fn nested_lists() {
        let t = loads("(a (b c) (d (e f)))").unwrap();
        assert_eq!(t, Node::List(vec![a("a"), Node::List(vec![a("b"), a("c")]), Node::List(vec![a("d"), Node::List(vec![a("e"), a("f")])])]));
    }

    #[test]
    fn quoted_vs_bare() {
        let Node::List(v) = loads("(prop \"1k\" 1k)").unwrap() else { panic!() };
        assert_eq!(unquote(&v[1]), "1k");
        assert_eq!(v[2], a("1k"));
        assert_ne!(v[1], v[2]);
    }

    #[test]
    fn escaped_quotes() {
        let Node::List(v) = loads(r#"(property "Value" "4k7 \"precision\"")"#).unwrap() else { panic!() };
        assert_eq!(unquote(&v[2]), "4k7 \"precision\"");
    }

    #[test]
    fn malformed_input_is_an_error() {
        for bad in ["(a", "a)", "(a \"unterminated", ""] {
            assert!(loads(bad).is_err(), "{bad:?}");
        }
    }
}
