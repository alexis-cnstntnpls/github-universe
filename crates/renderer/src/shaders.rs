//! Chargement des shaders WGSL embarqués (compilés à la volée par wgpu/naga).
//! Le marqueur `// COMMON_HASH` est remplacé par le contenu de `common.wgsl`.

pub const COMMON: &str = include_str!("../../../shaders/common.wgsl");

pub fn load(name: &str) -> String {
    let src: &str = match name {
        "bg" => include_str!("../../../shaders/bg.wgsl"),
        "stars" => include_str!("../../../shaders/stars.wgsl"),
        "aggregate" => include_str!("../../../shaders/aggregate.wgsl"),
        "links" => include_str!("../../../shaders/links.wgsl"),
        "post" => include_str!("../../../shaders/post.wgsl"),
        "planets" => include_str!("../../../shaders/planets.wgsl"),
        "galaxy" => include_str!("../../../shaders/galaxy.wgsl"),
        other => panic!("shader inconnu: {other}"),
    };
    src.replace("// COMMON_HASH", COMMON)
}

pub const ALL_SHADERS: &[&str] = &[
    "bg",
    "stars",
    "aggregate",
    "links",
    "post",
    "planets",
    "galaxy",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_shaders_validate_with_naga() {
        for name in ALL_SHADERS {
            let src = load(name);
            let module = naga::front::wgsl::parse_str(&src)
                .unwrap_or_else(|e| panic!("shader {name} invalide:\n{e}"));
            let mut validator = naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            );
            validator
                .validate(&module)
                .unwrap_or_else(|e| panic!("validation {name} échouée:\n{e:?}"));
        }
    }
}
