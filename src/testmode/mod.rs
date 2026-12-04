//! Test Mode: a self-running test of this computer's playback, started from the
//! Tools menu with no command line. `assets` makes the media ready (free
//! downloads, or generated), `plan` builds the three test shows, `session`
//! runs one while logging and puts the user's show back, `analysis` judges
//! the numbers, and `gui` is the window. Each level comes in two flavours:
//! the cue tests (a lap of cues handing over to each other) and the timeline
//! tests (`plan::build_timeline`, a timeline list and group that `timeline`
//! drives, pressing GO where a pause waits for it). The window asks for a
//! length and what to test (`choice`); several parts ticked run one after
//! another as one test (`sequence`). The 3D stage part (`stage`) plays the
//! cue list's lap with and without the 3D stage and compares the displays.

pub mod analysis;
pub mod assets;
pub mod bundle;
pub mod ceiling;
pub mod ceiling_run;
pub mod choice;
pub mod decode;
pub mod feature;
pub mod fleet;
pub mod full;
pub mod gui;
pub mod hitches;
pub mod mapped;
#[cfg(test)]
pub mod net_demo;
pub mod net_judge;
pub mod network;
pub mod plan;
pub mod previews;
pub mod selftest;
pub mod sequence;
pub mod session;
pub mod stage;
pub mod syncflash;
pub mod timeline;

use serde::{Deserialize, Serialize};
pub use session::TestMode;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    Short,
    Medium,
    Long,
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Short, Level::Medium, Level::Long];

    pub fn label(self) -> &'static str {
        match self {
            Level::Short => "Short",
            Level::Medium => "Medium",
            Level::Long => "Long",
        }
    }

    pub fn bit(self) -> u8 {
        match self {
            Level::Short => 1,
            Level::Medium => 2,
            Level::Long => 4,
        }
    }
}

/// What a test plays: a lap of cues, or timelines.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Flavour {
    #[default]
    Cues,
    Timeline,
    /// The 3D stage part (`stage`): the cue list's lap round and round,
    /// with and without the 3D stage.
    Stage,
}

impl Flavour {
    /// What the test is called: "Medium", or "Timeline medium".
    pub fn name(self, level: Level) -> String {
        match self {
            Flavour::Cues => level.label().to_string(),
            Flavour::Timeline => format!("Timeline {}", level.label().to_lowercase()),
            Flavour::Stage => format!("3D stage {}", level.label().to_lowercase()),
        }
    }
}

/// One at a time for the tests here that play a whole test show through real
/// FFmpeg against the clock: several at once starved a Windows CI runner until
/// a clip's FFmpeg took ten seconds to start and missed its place.
#[cfg(test)]
pub(crate) fn heavy() -> std::sync::MutexGuard<'static, ()> {
    static HEAVY: std::sync::Mutex<()> = std::sync::Mutex::new(());
    HEAVY
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
