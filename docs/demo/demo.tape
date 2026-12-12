# The README GIF, recorded with charmbracelet/vhs in the made-up demo home.
# Run it through docs/demo/demo.sh gif, which builds the home and sets
# DEMO_HOME and DEMO_HUD; nothing from the real machine is on screen.
#
# Keep it under ~25 s: a GIF that loops before the reader finishes reads as
# fast, one that runs a minute reads as slow.

Output docs/demo.gif

Set Shell "zsh"
Set FontFamily "FiraMono Nerd Font"
Set FontSize 15
Set Width 1500
Set Height 900
Set Padding 20
Set Theme { "name": "lattice", "background": "#0a0b0c", "foreground": "#b6bec7", "cursor": "#e0873c", "selection": "#e0873c" }
Set Framerate 30
Set TypingSpeed 60ms

# A clean shell in the demo home: no real rc files, prompt or hostname.
Hide
Type `exec env -i HOME="$DEMO_HOME" TERM=xterm-256color USER=demo SHELL=/bin/zsh PATH="$DEMO_HOME/.demo-bin:${DEMO_HUD%/hud}:/usr/bin:/bin:/usr/sbin:/sbin" zsh`
Enter
Sleep 1s
Type "cd ~ && clear"
Enter
Sleep 500ms
Show

# --- boot ---------------------------------------------------------------------
Type "hud"
Enter
Sleep 4s

# --- u jumps to the project that needs you --------------------------------------
Type "u"
Sleep 2500ms

# --- the command palette ----------------------------------------------------------
Ctrl+p
Sleep 600ms
Type "engage"
Sleep 1800ms
Escape
Sleep 400ms

# --- files by tool, then the built-in shell -----------------------------------------
Type "2"
Sleep 2200ms
Type "3"
Sleep 1200ms
Type "git log --oneline -3"
Enter
Sleep 2s
Ctrl+]
Type "1"
Sleep 600ms

# --- apps: tab to the systems panel ---------------------------------------------------
Tab
Tab
Sleep 1800ms

# --- themes -------------------------------------------------------------------------------
Type "t"
Sleep 1400ms
Type "t"
Sleep 1400ms
Ctrl+q
Sleep 300ms
