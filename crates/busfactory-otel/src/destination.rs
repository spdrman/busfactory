use crate::Destination;

impl Destination {
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Option<Destination>, String> {
        let _ = get;
        Ok(None)
    }
}
