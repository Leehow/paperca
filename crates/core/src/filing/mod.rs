//! Files in the library folder (DESIGN §6.7): library file names, and journaled copies, moves
//! and trashing (`moves`), each written as `planned` before any bytes move so startup recovery
//! can finish or roll back what a crash interrupted. Shared by the iCloud import (copies) and
//! the Downloads organizer (moves).

mod copy;
mod moves;
mod naming;
#[cfg(windows)]
mod recycle;

pub use copy::{Recovery, copy_into_library};
pub use moves::{move_into_library, trash_file, undo};
pub use naming::{NameParts, library_name};

use crate::Result;
use paperca_store::Store;

/// Finish or roll back journal rows a crash left `planned`. Cheap; call at startup.
pub fn recover_journal(store: &Store) -> Result<Recovery> {
    let mut r = copy::recover_planned_copies(store)?;
    let (done, back) = moves::recover_planned_moves(store)?;
    r.completed += done;
    r.rolled_back += back;
    Ok(r)
}
