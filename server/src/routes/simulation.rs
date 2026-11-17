use axum::{Json, extract::State, response::IntoResponse};
use sqlx::PgPool;

use crate::utils::{
    competitor::{CompetitorContext, validate_request_constraints},
    http::{AppError, AppJson},
    simulation,
    types::SimulationRequest,
};

const SIMULATION_COUNT: u32 = 100_000;

pub async fn simulation_handler(
    State(pool): State<PgPool>,
    AppJson(payload): AppJson<SimulationRequest>,
) -> Result<impl IntoResponse, AppError> {
    validate_request_constraints(
        &payload.competitor_ids,
        payload.start_date,
        payload.end_date,
        payload.half_life,
    )?;

    let ctx = CompetitorContext::load(
        &pool,
        &payload.competitor_ids,
        &payload.event_id,
        payload.start_date,
        payload.end_date,
        payload.half_life,
    )
    .await?;

    let ctx = match payload.entered_times {
        Some(entries) => ctx.with_manual_entries(entries)?,
        None => ctx,
    };

    let include_dnf = payload.include_dnf.unwrap_or(false);
    let event_type = ctx.event_type;
    let competitors = ctx.competitors;
    let response = tokio::task::spawn_blocking(move || {
        let results = simulation::run_simulations(
            &competitors,
            event_type,
            include_dnf,
            SIMULATION_COUNT,
            true,
        );

        simulation::format_results(competitors, results, event_type.is_fmc())
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))?;

    Ok(Json(response).into_response())
}
