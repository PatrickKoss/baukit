#![cfg(test)]
#[test]
fn the_dependency_graph_compiles_a_single_rustls_crypto_provider() {
    let _ = hyper_rustls::HttpsConnectorBuilder::new().with_native_roots();
}
