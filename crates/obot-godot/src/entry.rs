//! The library's entry point, and the one `unsafe` of the workspace.
//!
//! Godot's binding declares an entry point as an `unsafe impl`, because the
//! engine calls it across the C boundary. The body is the binding's own:
//! nothing is written here but the name.
#![allow(unsafe_code)]

use godot::prelude::*;

struct OBotExtension;

#[gdextension(entry_symbol = obot_godot_init)]
unsafe impl ExtensionLibrary for OBotExtension {}
