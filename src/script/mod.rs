//! Scenes: what should happen to the structure on screen and how the camera
//! moves, written as a script in a small part of Python and played in the
//! viewport or made into a film.
//!
//! The language is a small interpreter of our own (`lang`, `eval`) and not
//! an embedded one. Of those there are, Starlark has no `while`, Rhai is not
//! Python to look at, and RustPython brings a whole standard library, files
//! and network among it, that would have to be kept out again. This one adds
//! nothing to build or ship, reaches nothing outside itself, and can be
//! stopped at any step.
//!
//! Running a script (`stage`) draws nothing: it writes down a timeline
//! (`motion`) that says for any moment where the camera is and what is
//! shown. Both the viewport and the film ask it, so they agree.

mod eval;
mod lang;
pub mod motion;
mod stage;
#[cfg(test)]
mod tests;

use std::sync::atomic::AtomicBool;

pub use eval::Limits;
pub use lang::Fault;
pub use motion::Timeline;
pub use stage::Set;

/// What a scene script's file name ends in.
pub const EXTENSION: &str = "scene";

/// The scripts that come along, by name.
pub const EXAMPLES: [(&str, &str); 4] = [
    (
        "Turntable",
        include_str!("../../samples/scenes/turntable.scene"),
    ),
    (
        "Ligand tour",
        include_str!("../../samples/scenes/ligands.scene"),
    ),
    (
        "Follow a chain",
        include_str!("../../samples/scenes/follow.scene"),
    ),
    (
        "Haemoglobin, the action film",
        include_str!("../../samples/scenes/haemoglobin.scene"),
    ),
];

/// A script that has run.
#[derive(Clone, Debug)]
pub struct Played {
    pub timeline: Timeline,
    pub printed: Vec<String>,
}

/// The stack a script runs on: calls inside calls take more than a thread
/// has as a rule, and the limit on them must come first.
const STACK: usize = 256 << 20;

/// Run a script and wait for what it comes to. It may take as long as
/// `limits` lets it, so this is no work for the thread that draws.
pub fn run(text: &str, set: &Set, limits: Limits, cancel: &AtomicBool) -> Result<Played, Fault> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("scene".into())
            .stack_size(STACK)
            .spawn_scoped(scope, || {
                let body = lang::parse(text)?;
                let stage = stage::Stage::new(set.clone());
                let mut it = eval::Interp::new(stage, limits, cancel);
                it.run(&body)?;
                Ok(Played {
                    timeline: it.host.finish(),
                    printed: it.core.printed,
                })
            })
            .map_err(|e| Fault::new(1, format!("the script could not be started: {e}")))?
            .join()
            .unwrap_or_else(|_| Err(Fault::new(1, "the script could not be run")))
    })
}
