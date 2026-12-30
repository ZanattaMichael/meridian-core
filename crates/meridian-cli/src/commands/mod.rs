//! One module per group of subcommands. Each takes what the arguments in
//! `args` parsed and returns a [`Failure`](super::Failure) or nothing.

pub(crate) mod describe;
pub(crate) mod diagnose;
pub(crate) mod doctor;
pub(crate) mod documents;
pub(crate) mod init;
pub(crate) mod inspect;
pub(crate) mod lab;
pub(crate) mod logs;
pub(crate) mod modules;
pub(crate) mod plugins;
pub(crate) mod retarget;
pub(crate) mod rules;
pub(crate) mod run;
pub(crate) mod secrets;
pub(crate) mod signing;
pub(crate) mod testing;

pub(crate) use diagnose::*;
pub(crate) use doctor::*;
pub(crate) use documents::*;
pub(crate) use init::*;
pub(crate) use inspect::*;
pub(crate) use lab::*;
pub(crate) use logs::*;
pub(crate) use modules::*;
pub(crate) use plugins::*;
pub(crate) use retarget::*;
pub(crate) use rules::*;
pub(crate) use run::*;
pub(crate) use secrets::*;
pub(crate) use signing::*;
pub(crate) use testing::*;
