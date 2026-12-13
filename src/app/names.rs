use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::Role;

pub const DEFAULT: [&str; 2] = ["Surface 1", "Surface 2"];

pub const MAX_CHARS: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceNames([String; 2]);

impl Default for SurfaceNames {
    fn default() -> Self {
        SurfaceNames(DEFAULT.map(String::from))
    }
}

impl SurfaceNames {
    pub fn new(first: &str, second: &str) -> SurfaceNames {
        let mut names = SurfaceNames::default();
        names.set(Role::Wt, first);
        names.set(Role::Ko, second);
        names
    }

    pub fn of(&self, role: Role) -> &str {
        &self.0[role.index()]
    }

    pub fn set(&mut self, role: Role, text: &str) {
        self.0[role.index()] = clean(text).unwrap_or_else(|| DEFAULT[role.index()].to_string());
    }

    pub fn is_default(&self) -> bool {
        *self == SurfaceNames::default()
    }

    pub fn clash(&self) -> bool {
        self.0[0].to_lowercase() == self.0[1].to_lowercase()
    }

    pub fn fill(&self, template: &str) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(at) = rest.find('{') {
            out.push_str(&rest[..at]);
            let after = &rest[at..];
            match [("{1}", &self.0[0]), ("{2}", &self.0[1])]
                .into_iter()
                .find(|(token, _)| after.starts_with(token))
            {
                Some((token, name)) => {
                    out.push_str(name);
                    rest = &after[token.len()..];
                }
                None => {
                    out.push('{');
                    rest = &after[1..];
                }
            }
        }
        out.push_str(rest);
        out
    }
}

fn clean(text: &str) -> Option<String> {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let cut: String = one_line.chars().take(MAX_CHARS).collect();
    let cut = cut.trim_end();
    (!cut.is_empty()).then(|| cut.to_string())
}

impl Serialize for SurfaceNames {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(s)
    }
}

impl<'de> Deserialize<'de> for SurfaceNames {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let [first, second] = <[String; 2]>::deserialize(d)?;
        Ok(SurfaceNames::new(&first, &second))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_start_as_surface_1_and_2_and_blank_brings_them_back() {
        let mut names = SurfaceNames::default();
        assert_eq!(
            [names.of(Role::Wt), names.of(Role::Ko)],
            ["Surface 1", "Surface 2"]
        );
        names.set(Role::Ko, "  Mutant\n line ");
        assert_eq!(names.of(Role::Ko), "Mutant line");
        names.set(Role::Ko, "   ");
        assert_eq!(names.of(Role::Ko), "Surface 2");
        assert!(names.is_default());
    }

    #[test]
    fn a_long_name_is_cut() {
        let names = SurfaceNames::new(&"é".repeat(40), "b");
        assert_eq!(names.of(Role::Wt).chars().count(), MAX_CHARS);
    }

    #[test]
    fn templates_take_both_names() {
        let names = SurfaceNames::new("Control", "Mutant");
        assert_eq!(names.fill("{2} / {1}"), "Mutant / Control");
        assert!(!names.clash());
        let odd = SurfaceNames::new("a {2}", "b");
        assert_eq!(
            odd.fill("{1} vs {2} {x}"),
            "a {2} vs b {x}",
            "a name is not read again"
        );
        assert!(SurfaceNames::new("Same", "same").clash());
    }

    #[test]
    fn names_are_saved_as_two_strings_and_cleaned_on_reading() {
        let names = SurfaceNames::new("Control", "Mutant");
        let text = serde_json::to_string(&names).unwrap();
        assert_eq!(text, r#"["Control","Mutant"]"#);
        let read: SurfaceNames = serde_json::from_str(r#"["", " Mutant "]"#).unwrap();
        assert_eq!(read, SurfaceNames::new("Surface 1", "Mutant"));
        assert!(serde_json::from_str::<SurfaceNames>(r#"["one"]"#).is_err());
    }
}
