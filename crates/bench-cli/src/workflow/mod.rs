//! What each command does, apart from reading its arguments and printing.
//! Every step reopens its inputs by ID and asks before it runs anything.
pub mod packages;
pub mod plan;
pub mod prepare;
pub mod run;
pub mod suite;
