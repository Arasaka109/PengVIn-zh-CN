//! What the engine needs from the title, as a trait. The DLL implements it with the title's own
//! routines; tests implement it with a mock, so every wardrobe flow runs on the host.
//! Every method is called on the title thread, once per frame at most per job; none may block.

use crate::catalog::Gender;
use crate::outfit::Piece;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GameError {
    /// The title is not in a state to answer (no player ped yet, a loading screen).
    NotReady,
    /// This build cannot do it (routine not proven, or not implemented yet).
    Unsupported,
    /// The title refused the request.
    Refused(&'static str),
    /// A fault was caught while calling the title; the feature should be switched off.
    Fault(&'static str),
}

pub trait Game {
    /// The player's body.
    fn body(&mut self) -> Result<Gender, GameError>;
    /// What the player wears now, as the title's live component list reports it.
    fn worn(&mut self) -> Result<Vec<Piece>, GameError>;
    /// Asks the title to load a piece's files. Safe to repeat.
    fn request(&mut self, piece: Piece) -> Result<(), GameError>;
    /// Whether the piece's files are loaded.
    fn resident(&mut self, piece: Piece) -> Result<bool, GameError>;
    /// Puts a loaded piece on, next to what is worn (the title queues the change as a job).
    fn equip(&mut self, piece: Piece) -> Result<(), GameError>;
    /// Takes the piece with this item id off.
    fn unequip(&mut self, item: u32) -> Result<(), GameError>;
    /// Body slider by the title's morph id. Not proven yet: the default says so.
    fn set_body_slider(&mut self, _id: u32, _value: f32) -> Result<(), GameError> {
        Err(GameError::Unsupported)
    }
    /// Height in centimetres. Not proven yet.
    fn set_height(&mut self, _cm: f32) -> Result<(), GameError> {
        Err(GameError::Unsupported)
    }
}
