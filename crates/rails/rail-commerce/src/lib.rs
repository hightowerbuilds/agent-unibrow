//! UCP and optional ACP checkout. See docs/ACP.md for payment boundaries.
//!
//! UCP stores publish a shopping service at `/.well-known/ucp`. The MCP
//! tools cover catalog, carts and checkout with payment on the merchant
//! page. UCP stores fetch the agent profile URL in each request.
//!
//! Enrolled ACP stores publish REST checkout at `/.well-known/acp.json`.
//! The connected desktop can request an approved, tokenized payment when
//! a compatible wallet and merchant have been explicitly configured.

mod acp;
pub mod ucp;
pub mod zinc;
pub mod delegated;
mod tools;

use router::{Rail, Tool};
use std::sync::Arc;

pub use ucp::{Client, Manifest, Money};

pub struct CommerceRail {
    client: Arc<Client>,
    acp: Option<Arc<acp::Routes>>,
}

impl CommerceRail {
    /// A rail talking to real stores, with the profile URL from
    /// `UNIBROW_UCP_PROFILE` or the default.
    pub fn new() -> Self {
        Self { client: Arc::new(Client::from_env()), acp: None }
    }

    /// No credential lookup in a test, standard workspace or legacy profile.
    pub fn configured() -> Result<Self, String> {
        Ok(Self { acp: acp::Routes::load()?, ..Self::new() })
    }

    /// A rail whose every store is served from `base` (an eval's local
    /// fixture server): manifests at `{base}/.well-known/ucp`.
    pub fn for_tests(base: String) -> Self {
        Self { client: Arc::new(Client::for_tests(base)), acp: None }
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
        tools::tools(self.client.clone(), self.acp.clone())
    }
}
