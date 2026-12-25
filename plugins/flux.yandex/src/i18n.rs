//! The translations are Flux's, asked of the host; the unit tests have no host: the English text
//! itself.

#[cfg(not(test))]
pub use flux_plugin_api::{tr, trf};

#[cfg(test)]
pub fn tr(text: &str) -> String {
    text.to_string()
}

#[cfg(test)]
pub fn trf(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    args.iter()
        .enumerate()
        .fold(template.to_string(), |text, (index, arg)| {
            text.replace(&format!("{{{index}}}"), &arg.to_string())
        })
}
