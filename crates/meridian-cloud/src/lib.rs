//! Meridian's own clients for the clouds' APIs (decision 0116).
//!
//! Two commands read a cloud directly rather than through a plugin:
//! `meridian lab sweep --by-tag` finds a lost lab's resources by their tags
//! (decision 0072), and `meridian import --from-cloud` reads what a resource
//! group holds and writes a document for it. Both need the same transport —
//! an HTTP agent, a token login, paging — so it lives here, in one crate the
//! CLI and the test crate both read, and not in the SDK, which every plugin
//! links.
//!
//! What this crate offers for an import is read-only by construction:
//! [`azure::Reader`] has no method that sends anything but a token request, a
//! Resource Graph query and a `GET`. The lab's deletes are built on
//! [`http`] in `meridian-test`, not here.
//!
//! Azure is the first cloud (issue 443); Google Cloud and AWS readers follow
//! in their own parts.

pub mod azure;
pub mod http;
