//! The value-format switcher of the Redis value viewer (P5.1 Task 4): the nine views of
//! `redisValuePresentation.ts` over a lazily-built [`ValueDetail`], and the View row that picks one.
//! `hex_viewer` draws the Hex view. Codecs and the Decode selector are P5.3's.

pub mod model;
pub mod switcher;
pub mod text;

pub use model::*;
pub use switcher::*;
