use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("Bad request: {0}")]
    BadRequest(String),
    #[error("Database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("Internal error: {0}")]
    Internal(String),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, error_message) = match self {
            AppError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            AppError::Database(e) => {
                eprintln!("Database error: {e}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error".to_string(),
                )
            }
            AppError::Internal(e) => {
                eprintln!("Internal error: {e}");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error".to_string(),
                )
            }
        };

        (status, Json(json!({ "error": error_message }))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt;

    use super::*;

    #[tokio::test]
    async fn test_bad_request_response() {
        let err = AppError::BadRequest("Test error message".to_string());
        let res = err.into_response();

        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        let body_bytes = res.into_body().collect().await.unwrap().to_bytes();
        let json_val: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(json_val["error"], "Test error message");
    }

    #[tokio::test]
    async fn test_internal_error_response() {
        let err = AppError::Internal("Sensitive internal failure details".to_string());
        let res = err.into_response();

        assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let body_bytes = res.into_body().collect().await.unwrap().to_bytes();
        let json_val: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(json_val["error"], "Internal Server Error");
    }

    #[tokio::test]
    async fn test_database_error_response() {
        let err: AppError = sqlx::Error::RowNotFound.into();
        let res = err.into_response();

        assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let body_bytes = res.into_body().collect().await.unwrap().to_bytes();
        let json_val: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(json_val["error"], "Internal Server Error");
    }

    #[test]
    fn test_app_error_display_and_source() {
        use std::error::Error;

        let bad_req = AppError::BadRequest("invalid query".to_string());
        assert_eq!(bad_req.to_string(), "Bad request: invalid query");
        assert!(bad_req.source().is_none());

        let db_err: AppError = sqlx::Error::RowNotFound.into();
        assert!(db_err.to_string().contains("Database error"));
        assert!(db_err.source().is_some());
    }
}
