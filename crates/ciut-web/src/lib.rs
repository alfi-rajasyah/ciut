//! Runs the web page of Ciut: the browser sends files, the engines of the core process them, and
//! the browser downloads the results.
//!
//! Everybody who can use the page can read its files, so each request needs the token that
//! [`Server::bind`] creates.

mod access;
mod action;
mod api;
mod download;
mod error;
mod folder;
mod server;
mod store;
mod zip;

pub use server::{Options, Server, Stop};
