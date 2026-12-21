//! The commerce rail (milestone M3): shopping through the Universal
//! Commerce Protocol, with Shopify stores as the first merchants.
//!
//! A store publishes what it supports at `https://{store}/.well-known/ucp`
//! ([`ucp::Manifest`]); its shopping service is an MCP endpoint
//! (`https://{shop}.myshopify.com/api/ucp/mcp` on Shopify) with catalog
//! and cart tools, and checkout sessions. The tools here cover discovery,
//! search, product details, carts and starting a checkout. Paying is not
//! done over the protocol yet: a checkout that needs the buyer is handed to
//! the browser rail at the store's `continue_url`, where the purchase
//! approval card, the spending limit and the Jev gate already apply. So
//! nothing in this crate can spend money.
//!
//! Every call carries the app's agent profile URL (`ucp-agent`); stores
//! fetch it before answering, so it has to be reachable on the public web
//! (`UNIBROW_UCP_PROFILE`, or the built-in default).

pub mod ucp;
pub mod zinc;
pub mod delegated;
mod tools;

use router::{Rail, Tool};
use std::sync::Arc;

pub use ucp::{Client, Manifest, Money};

pub struct CommerceRail {
    client: Arc<Client>,
}

impl CommerceRail {
    /// A rail talking to real stores, with the profile URL from
    /// `UNIBROW_UCP_PROFILE` or the default.
    pub fn new() -> Self {
        Self { client: Arc::new(Client::from_env()) }
    }

    /// A rail whose every store is served from `base` (an eval's local
    /// fixture server): manifests at `{base}/.well-known/ucp`.
    pub fn for_tests(base: String) -> Self {
        Self { client: Arc::new(Client::for_tests(base)) }
    }
}

impl Default for CommerceRail {
    fn default() -> Self {
        Self::new()
    }
}

impl Rail for CommerceRail {
    fn name(&self) -> &'static str {
        "commerce"
    }

    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        tools::tools(self.client.clone())
    }
}
