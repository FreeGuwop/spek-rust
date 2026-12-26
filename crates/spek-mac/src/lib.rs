//! The Spek app for macOS.

pub mod canvas;
mod delegate;
mod menu;
pub mod model;
mod ruler;
mod scene;
mod session;
#[cfg(test)]
mod testing;

pub use delegate::Delegate;
