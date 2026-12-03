/// Links an operation's input type to the daemon method name it is
/// dispatched under. Implemented by the `register_*` macros; clients use
/// the associated constant to address queries and actions over the wire.
pub trait Wire {
	const METHOD: &'static str;
}

/// `core.status` is the only operation that takes no input, and `Wire` can
/// only be implemented for `()` here, beside the trait.
impl Wire for () {
	const METHOD: &'static str = "query:core.status";
}

/// The two questions an action answers before it runs, each its own wire
/// method over the action's input: `validate:<name>` and `preview:<name>`
/// beside `action:<name>.input`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preflight {
	Validate,
	Preview,
}

impl Preflight {
	pub fn prefix(self) -> &'static str {
		match self {
			Self::Validate => "validate",
			Self::Preview => "preview",
		}
	}
}

/// An action's short name from its wire method: `files.merge` from
/// `action:files.merge.input`. `None` for a method that is not an action's.
pub fn action_name(method: &str) -> Option<&str> {
	method.strip_prefix("action:")?.strip_suffix(".input")
}

/// The wire method of a preflight check over an action: `validate:files.merge` for
/// `action:files.merge.input`.
pub fn preflight_method(action_method: &str, preflight: Preflight) -> Option<String> {
	action_name(action_method).map(|name| format!("{}:{name}", preflight.prefix()))
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_rail_is_addressed_by_its_actions_name() {
		assert_eq!(action_name("action:files.merge.input"), Some("files.merge"));
		assert_eq!(action_name("query:paths.compare"), None);
		assert_eq!(
			preflight_method("action:files.merge.input", Preflight::Validate).as_deref(),
			Some("validate:files.merge")
		);
		assert_eq!(
			preflight_method("action:files.merge.input", Preflight::Preview).as_deref(),
			Some("preview:files.merge")
		);
		assert_eq!(
			preflight_method("query:paths.compare", Preflight::Preview),
			None
		);
	}
}
