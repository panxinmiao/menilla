//! Read-only audio source policy supplied by each application.
use anyhow::Result;
use benilla_formats::Chain;
use std::sync::Arc;
pub trait StreamSource: Send + Sync {
    fn read(&self, chain: &Chain, name: &str) -> Result<Vec<u8>>;
    fn contains(&self, chain: &Chain, name: &str) -> bool;
}
pub type SharedStreamSource = Arc<dyn StreamSource>;
pub struct ChainStreamSource;
impl StreamSource for ChainStreamSource {
    fn read(&self, chain: &Chain, name: &str) -> Result<Vec<u8>> {
        chain.read(name)
    }
    fn contains(&self, chain: &Chain, name: &str) -> bool {
        chain.contains(name)
    }
}
