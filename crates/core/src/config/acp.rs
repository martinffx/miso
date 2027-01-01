use super::ProviderId;

/// A trusted launch command from the user's configuration. Keep arguments out of diagnostics.
#[derive(Clone, PartialEq, Eq)]
pub struct AcpProfile {
    pub(super) id: ProviderId,
    command: String,
    args: Vec<String>,
}

impl std::fmt::Debug for AcpProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpProfile")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl AcpProfile {
    pub(super) fn parse(id: ProviderId, entry: &toml::Table) -> Result<Self, String> {
        let key = format!("providers.{id}");
        for field in entry.keys() {
            if !matches!(field.as_str(), "type" | "command" | "args") {
                return Err(format!("{key}.{field}: unknown key for an ACP profile"));
            }
        }
        let command = entry
            .get("command")
            .and_then(toml::Value::as_str)
            .filter(|s| {
                let path = std::path::Path::new(s);
                !s.trim().is_empty()
                    && !s.contains('\0')
                    && (path.is_absolute() || path.file_name() == Some(std::ffi::OsStr::new(s)))
            })
            .ok_or_else(|| {
                format!("{key}.command: expected an executable name or absolute path without NUL")
            })?;
        let args = match entry.get("args") {
            None => Vec::new(),
            Some(value) => value
                .as_array()
                .ok_or_else(|| format!("{key}.args: expected an array of strings"))?
                .iter()
                .enumerate()
                .map(|(index, arg)| {
                    arg.as_str()
                        .filter(|s| !s.contains('\0'))
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            format!("{key}.args[{index}]: expected a string without NUL")
                        })
                })
                .collect::<Result<_, _>>()?,
        };
        Ok(Self {
            id,
            command: command.to_owned(),
            args,
        })
    }

    pub fn command(&self) -> &str {
        &self.command
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }
}
