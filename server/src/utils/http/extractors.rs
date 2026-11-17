use axum::{
    Json,
    extract::{
        FromRequest, FromRequestParts, Query, Request,
        rejection::{JsonRejection, QueryRejection},
    },
    http::request::Parts,
};
use serde::de::DeserializeOwned;

use super::AppError;

/// JSON extractor that returns the application's standard JSON error body.
pub struct AppJson<T>(pub T);

impl<T, S> FromRequest<S> for AppJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(req, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(|rejection: JsonRejection| AppError::BadRequest(rejection.body_text()))
    }
}

/// Query extractor that returns the application's standard JSON error body.
pub struct AppQuery<T>(pub T);

impl<T, S> FromRequestParts<S> for AppQuery<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(value)| Self(value))
            .map_err(|rejection: QueryRejection| AppError::BadRequest(rejection.body_text()))
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{StatusCode, header::CONTENT_TYPE},
        response::IntoResponse,
    };
    use http_body_util::BodyExt;
    use serde::Deserialize;

    use super::*;

    async fn error_json(err: AppError) -> serde_json::Value {
        let response = err.into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&body).unwrap()
    }

    #[tokio::test]
    async fn app_json_rejection_uses_json_error_body() {
        let request = Request::builder()
            .method("POST")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from("{"))
            .unwrap();

        let err = match AppJson::<serde_json::Value>::from_request(request, &()).await {
            Ok(_) => panic!("invalid JSON should be rejected"),
            Err(err) => err,
        };

        let body = error_json(err).await;
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
        );
    }

    #[derive(Deserialize)]
    struct QueryParams {
        #[allow(dead_code)]
        offset: i32,
    }

    #[tokio::test]
    async fn app_query_rejection_uses_json_error_body() {
        let (mut parts, _) = Request::builder()
            .uri("/?offset=not-a-number")
            .body(())
            .unwrap()
            .into_parts();

        let err = match AppQuery::<QueryParams>::from_request_parts(&mut parts, &()).await {
            Ok(_) => panic!("invalid query should be rejected"),
            Err(err) => err,
        };

        let body = error_json(err).await;
        assert!(
            body["error"]
                .as_str()
                .is_some_and(|value| !value.is_empty())
        );
    }
}
