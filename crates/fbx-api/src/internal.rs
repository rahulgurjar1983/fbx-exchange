use axum::Router;

/// The custody listener's routes.
pub fn custody<S: Clone + Send + Sync + 'static>(service: S) -> Router {
    Router::<S>::new().with_state(service)
}

/// The operator listener's routes.
pub fn operator<S: Clone + Send + Sync + 'static>(service: S) -> Router {
    Router::<S>::new().with_state(service)
}

/// The verifier listener's routes.
pub fn verifier<S: Clone + Send + Sync + 'static>(service: S) -> Router {
    Router::<S>::new().with_state(service)
}
