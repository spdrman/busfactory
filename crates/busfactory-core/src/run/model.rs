//! Turning a driver definition's `model` into a provider-native id.
//!
//! The built-in drivers name their model with a reserved alias (`default_model`,
//! `instructor_model`, `navigator_model`, `swarm_model`) that stands for the `defaults.*` key of the
//! same name, or with `inherit`. Neither is a real alias, so the provider never sees them.

use busfactory_provider::{AliasTable, ModelId, ModelRef, Provider};

/// The `defaults.*` model keys from config. `None` means the key is unset.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ModelDefaults {
    pub default_model: Option<ModelRef>,
    pub instructor_model: Option<ModelRef>,
    pub navigator_model: Option<ModelRef>,
    pub swarm_model: Option<ModelRef>,
}

/// `model` with a reserved alias replaced by its `defaults.*` value; an unset key is `inherit`.
pub fn expand(model: &ModelRef, defaults: &ModelDefaults) -> ModelRef {
    let named = match model {
        ModelRef::Alias(a) => match a.as_str() {
            "default_model" => &defaults.default_model,
            "instructor_model" => &defaults.instructor_model,
            "navigator_model" => &defaults.navigator_model,
            "swarm_model" => &defaults.swarm_model,
            _ => return model.clone(),
        },
        other => return other.clone(),
    };
    named.clone().unwrap_or(ModelRef::Inherit)
}

/// Resolves `model` for `provider`. A reserved alias becomes its `defaults.*` value, and an unset
/// key falls back to `inherit`. `inherit` takes the parent's model, or the session default for a
/// shift without a parent. `None` when nothing names a model the provider knows.
pub fn resolve_model(
    model: &ModelRef,
    defaults: &ModelDefaults,
    parent: Option<&ModelId>,
    provider: &dyn Provider,
    aliases: &AliasTable,
) -> Option<ModelId> {
    match expand(model, defaults) {
        ModelRef::Inherit => match parent {
            Some(p) => Some(p.clone()),
            None => match defaults.default_model.as_ref()? {
                ModelRef::Inherit => None,
                r => provider.resolve_model(r, aliases),
            },
        },
        r => provider.resolve_model(&r, aliases),
    }
}
