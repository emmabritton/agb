use crate::{Colour, Colours, debug::DebugFlag};

pub(crate) trait Config {
    fn images(&self) -> Vec<(String, &dyn Image)>;
    fn transparent_colour(&self) -> Option<Colour>;
    fn debug(&self) -> Option<&DebugFlag>;
}

pub(crate) trait Image {
    fn filename(&self) -> String;
    fn colours(&self) -> Colours;
    fn deduplicate(&self) -> bool;
}
