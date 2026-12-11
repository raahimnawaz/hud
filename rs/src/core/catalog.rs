//! The shipped app catalogue, compiled in so the binary needs no data files.
pub const CATALOGS: &[(&str, &str)] = &[
    ("cad", include_str!("../../../hud/catalog/cad.yaml")),
    ("dev", include_str!("../../../hud/catalog/dev.yaml")),
    ("eda", include_str!("../../../hud/catalog/eda.yaml")),
    ("embedded", include_str!("../../../hud/catalog/embedded.yaml")),
    ("fabrication", include_str!("../../../hud/catalog/fabrication.yaml")),
    ("ml", include_str!("../../../hud/catalog/ml.yaml")),
    ("networking", include_str!("../../../hud/catalog/networking.yaml")),
    ("numerical", include_str!("../../../hud/catalog/numerical.yaml")),
    ("robotics", include_str!("../../../hud/catalog/robotics.yaml")),
    ("simulation", include_str!("../../../hud/catalog/simulation.yaml")),
    ("vision", include_str!("../../../hud/catalog/vision.yaml")),
];
