//! Capabilities at runtime (#476). Stub: the red tests run against this.

/// The host's handle on the live capability set.
#[derive(Clone)]
pub struct Control(());

impl Control {
    pub(crate) fn stub() -> Self {
        Self(())
    }
    pub fn command(&self, _line: &str) -> String {
        "not implemented".into()
    }
    pub fn take_notices(&self) -> Vec<String> {
        Vec::new()
    }
    pub async fn notify_changed(&self) {}
}
