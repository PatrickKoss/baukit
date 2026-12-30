use http::Method;
use utoipa::openapi::OpenApi;

/// Returns the method and path of every operation under `paths`, in the order of the document.
///
/// Webhooks and callbacks are requests to other servers and stay out. An additional operation whose
/// name is no HTTP token cannot be requested and stays out too.
#[must_use]
pub fn operations(openapi: &OpenApi) -> Vec<(Method, &str)> {
    openapi
        .paths
        .paths
        .iter()
        .flat_map(|(path, item)| {
            let fixed = [
                (Method::GET, item.get.is_some()),
                (Method::PUT, item.put.is_some()),
                (Method::POST, item.post.is_some()),
                (Method::DELETE, item.delete.is_some()),
                (Method::OPTIONS, item.options.is_some()),
                (Method::HEAD, item.head.is_some()),
                (Method::PATCH, item.patch.is_some()),
                (Method::TRACE, item.trace.is_some()),
            ];
            let query = item.query.is_some().then_some("QUERY");
            let named = query
                .into_iter()
                .chain(item.additional_operations.keys().map(String::as_str))
                .filter_map(|name| Method::from_bytes(name.as_bytes()).ok());
            fixed
                .into_iter()
                .filter_map(|(method, documented)| documented.then_some(method))
                .chain(named)
                .map(|method| (method, path.as_str()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn every_kind_of_operation_is_listed() -> Result<(), Box<dyn std::error::Error>> {
        let operation = json!({"responses": {}});
        let methods = [
            "get", "put", "post", "delete", "options", "head", "patch", "trace", "query",
        ];
        let mut item: serde_json::Map<_, _> = methods
            .map(|method| (method.to_owned(), operation.clone()))
            .into_iter()
            .collect();
        item.insert("additionalOperations".into(), json!({"COPY": operation}));
        let document: OpenApi = serde_json::from_value(json!({
            "openapi": "3.2.0",
            "info": {"title": "Fixture", "version": "1"},
            "paths": {"/v1/notes/{id}": item},
            "webhooks": {"changed": {"post": operation}},
        }))?;

        let mut listed: Vec<_> = operations(&document)
            .into_iter()
            .map(|(method, path)| format!("{method} {path}"))
            .collect();
        listed.sort();
        let mut expected: Vec<_> = methods
            .iter()
            .chain(&["copy"])
            .map(|method| format!("{} /v1/notes/{{id}}", method.to_uppercase()))
            .collect();
        expected.sort();
        assert_eq!(listed, expected);
        Ok(())
    }
}
