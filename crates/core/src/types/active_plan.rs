use serde::{Deserialize, Serialize};

/// A generated draft filename relative to the Project's plan directory.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct ActivePlan(String);

impl ActivePlan {
    pub fn filename(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ActivePlan {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        let slug = name.strip_suffix(".md").ok_or("invalid plan extension")?;
        if name.len() > 255
            || slug.split('-').count() < 3
            || !slug.split('-').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            })
        {
            return Err("invalid plan filename");
        }
        Ok(Self(name))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn old_sessions_have_no_active_plan_and_invalid_plan_names_are_rejected() {
        use super::super::Session;
        let initial = Session::default();
        let mut value = serde_json::to_value(&initial).unwrap();
        assert!(value.get("active_plan").is_none());
        assert!(
            Session::from_value_for_test(value.clone())
                .unwrap()
                .active_plan()
                .is_none()
        );
        for name in [
            "../bad.md",
            "/bad.md",
            "bad.txt",
            "a-b-.md",
            "a-b-c\\d.md",
            ".md",
        ] {
            value["active_plan"] = name.into();
            assert!(Session::from_value_for_test(value.clone()).is_err());
        }
    }
}
