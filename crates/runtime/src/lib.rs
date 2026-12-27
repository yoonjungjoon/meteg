mod fixture;
pub use fixture::InvestigationPlan;
mod coordinator;
pub use coordinator::digest;
mod commands;
pub mod ports;
pub mod recovery;
pub use commands::*;

pub struct Coordinator<S> {
    store: S,
}
impl<S> Coordinator<S> {
    pub fn new(store: S) -> Self {
        Self { store }
    }
    pub fn store(&self) -> &S {
        &self.store
    }
}
