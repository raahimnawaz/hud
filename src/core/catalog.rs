//! The shipped app catalogue, compiled in so the binary needs no data files.
pub const CATALOGS: &[(&str, &str)] = &[
    ("cad", include_str!("../../catalog/cad.yaml")),
    ("dev", include_str!("../../catalog/dev.yaml")),
    ("eda", include_str!("../../catalog/eda.yaml")),
    ("embedded", include_str!("../../catalog/embedded.yaml")),
    ("fabrication", include_str!("../../catalog/fabrication.yaml")),
    ("ml", include_str!("../../catalog/ml.yaml")),
    ("networking", include_str!("../../catalog/networking.yaml")),
    ("numerical", include_str!("../../catalog/numerical.yaml")),
    ("robotics", include_str!("../../catalog/robotics.yaml")),
    ("simulation", include_str!("../../catalog/simulation.yaml")),
    ("vision", include_str!("../../catalog/vision.yaml")),
];
