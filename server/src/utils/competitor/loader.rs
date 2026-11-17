use std::collections::{HashMap, HashSet};

use chrono::{Months, NaiveDate};
use sqlx::PgPool;

use super::model::Competitor;
use crate::utils::{
    database,
    http::AppError,
    wca::{EventType, clean_and_validate_wca_id},
};

const MAX_COMPETITORS: usize = 32;
const MIN_WINDOW_DAYS: i64 = 28;
// Generous enough to cover all WCA history, but rejects absurd ranges.
const MAX_SIMULATION_WINDOW_DAYS: i64 = 31 * 12 * 50;

struct CompetitorData {
    event_type: EventType,
    valid_ids: Vec<String>,
    names_map: HashMap<String, (String, String)>,
    result_rows: Vec<database::CompetitorRow>,
}

async fn load_competitor_data(
    pool: &PgPool,
    competitor_ids: &[String],
    event_id: &str,
    start_date: NaiveDate,
    end_date: NaiveDate,
) -> Result<CompetitorData, AppError> {
    let event_type = EventType::from_id(event_id)
        .ok_or_else(|| AppError::BadRequest(format!("Invalid event: {event_id}")))?;

    let valid_ids = validate_competitor_ids(competitor_ids)?;

    let (result_rows, name_rows) = tokio::join!(
        database::fetch_competitor_results(pool, &valid_ids, event_id, start_date, end_date),
        database::fetch_competitor_names(pool, &valid_ids)
    );

    let names_map = name_rows?
        .into_iter()
        .map(|row| (row.person_id, (row.name, row.country_iso2)))
        .collect();

    Ok(CompetitorData {
        event_type,
        valid_ids,
        names_map,
        result_rows: result_rows?,
    })
}

pub struct CompetitorContext {
    pub competitors: Vec<Competitor>,
    pub event_type: EventType,
}

impl CompetitorContext {
    pub async fn load(
        pool: &PgPool,
        competitor_ids: &[String],
        event_id: &str,
        start_date: NaiveDate,
        end_date: NaiveDate,
        half_life: f32,
    ) -> Result<Self, AppError> {
        let CompetitorData {
            event_type,
            valid_ids,
            mut names_map,
            result_rows,
        } = load_competitor_data(pool, competitor_ids, event_id, start_date, end_date).await?;

        let grouped_by_date = database::group_results_by_date(result_rows);
        let mut dated_results_map = database::convert_to_dated_results(grouped_by_date, end_date);

        let competitors: Vec<Competitor> = valid_ids
            .into_iter()
            .map(|id| {
                let (name, country_iso2) = names_map
                    .remove(&id)
                    .unwrap_or_else(|| (id.clone(), String::new()));
                let results = dated_results_map.remove(&id).unwrap_or_default();
                Competitor::new(name, id, country_iso2, &results, half_life)
            })
            .collect();

        Ok(Self {
            competitors,
            event_type,
        })
    }

    pub fn with_manual_entries(mut self, entries: Vec<Vec<i32>>) -> Result<Self, AppError> {
        if entries.len() > self.competitors.len() {
            return Err(AppError::BadRequest(
                "entered_times has more entries than competitors".into(),
            ));
        }

        let max_solves = self.event_type.num_solves();
        if entries.iter().any(|times| times.len() > max_solves) {
            return Err(AppError::BadRequest(format!(
                "Each competitor can have at most {max_solves} entered times"
            )));
        }

        for (comp, times) in self.competitors.iter_mut().zip(entries) {
            comp.entered_results = times;
        }

        Ok(self)
    }
}

pub struct HistoryContext {
    pub event_type: EventType,
    pub valid_ids: Vec<String>,
    pub names_map: HashMap<String, (String, String)>,
    pub grouped_results: HashMap<String, HashMap<NaiveDate, Vec<i32>>>,
    pub half_life: f32,
}

impl HistoryContext {
    pub async fn load(
        pool: &PgPool,
        competitor_ids: &[String],
        event_id: &str,
        fetch_start: NaiveDate,
        fetch_end: NaiveDate,
        half_life: f32,
    ) -> Result<Self, AppError> {
        let CompetitorData {
            event_type,
            valid_ids,
            names_map,
            result_rows,
        } = load_competitor_data(pool, competitor_ids, event_id, fetch_start, fetch_end).await?;

        let grouped_results = database::group_results_by_date(result_rows);

        Ok(Self {
            event_type,
            valid_ids,
            names_map,
            grouped_results,
            half_life,
        })
    }

    pub fn build_competitors_for_window(
        &self,
        window_start: NaiveDate,
        window_end: NaiveDate,
    ) -> Vec<Competitor> {
        self.valid_ids
            .iter()
            .map(|id| {
                let stats = self.grouped_results.get(id).and_then(|raw_data| {
                    let iter = raw_data
                        .iter()
                        .filter(|(date, _)| **date >= window_start && **date <= window_end)
                        .map(|(date, times)| {
                            ((window_end - *date).num_days() as i32, times.as_slice())
                        });
                    Competitor::calculate_stats_iter(iter, self.half_life)
                });

                let (name, country_iso2) = self
                    .names_map
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| (id.clone(), String::new()));

                Competitor::from_stats(name, id.clone(), country_iso2, stats)
            })
            .collect()
    }

    pub fn calculate_fetch_start(start_date: NaiveDate, history_steps: u32) -> NaiveDate {
        // Add 2 extra months as safety buffer
        start_date
            .checked_sub_months(Months::new(history_steps + 2))
            .unwrap_or(start_date)
    }
}

pub fn validate_competitor_ids(ids: &[String]) -> Result<Vec<String>, AppError> {
    let valid_ids: Vec<String> = ids
        .iter()
        .map(|id| {
            clean_and_validate_wca_id(id)
                .ok_or_else(|| AppError::BadRequest(format!("Invalid ID: {id}")))
        })
        .collect::<Result<_, _>>()?;

    let mut seen = HashSet::with_capacity(valid_ids.len());
    if let Some(duplicate) = valid_ids.iter().find(|id| !seen.insert(id.as_str())) {
        return Err(AppError::BadRequest(format!("Duplicate ID: {duplicate}")));
    }

    Ok(valid_ids)
}

/// Validate common request constraints (competitors, half-life, date range).
pub fn validate_request_constraints(
    competitor_ids: &[String],
    start_date: NaiveDate,
    end_date: NaiveDate,
    half_life: f32,
) -> Result<(), AppError> {
    if competitor_ids.is_empty() {
        return Err(AppError::BadRequest(
            "At least one competitor is required".into(),
        ));
    }

    if competitor_ids.len() > MAX_COMPETITORS {
        return Err(AppError::BadRequest(format!(
            "Max {MAX_COMPETITORS} competitors"
        )));
    }

    if !half_life.is_finite() || half_life <= 0.0 {
        return Err(AppError::BadRequest(
            "Half-life must be a positive finite number".into(),
        ));
    }

    validate_date_range(
        start_date,
        end_date,
        Some(MIN_WINDOW_DAYS),
        Some(MAX_SIMULATION_WINDOW_DAYS),
    )
}

pub fn validate_date_range(
    start_date: NaiveDate,
    end_date: NaiveDate,
    min_days: Option<i64>,
    max_days: Option<i64>,
) -> Result<(), AppError> {
    let window_days = (end_date - start_date).num_days();

    if let Some(min) = min_days
        && window_days < min
    {
        return Err(AppError::BadRequest(format!(
            "Date window too short (min {min} days)"
        )));
    }

    if let Some(max) = max_days
        && window_days > max
    {
        return Err(AppError::BadRequest(format!(
            "Date window too long (max {max} days)"
        )));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_competitor_ids() {
        let valid = vec!["2015MCKE02".to_string(), "1982THAI01".to_string()];
        let res = validate_competitor_ids(&valid);
        assert!(res.is_ok());
        assert_eq!(res.unwrap(), vec!["2015MCKE02", "1982THAI01"]);

        let invalid = vec!["2015MCKE02".to_string(), "INVALID".to_string()];
        assert!(matches!(
            validate_competitor_ids(&invalid),
            Err(AppError::BadRequest(_))
        ));

        // Duplicates are rejected, including case-only differences that normalize
        // to the same WCA ID.
        let duplicate = vec!["2015MCKE02".to_string(), "2015MCKE02".to_string()];
        assert!(matches!(
            validate_competitor_ids(&duplicate),
            Err(AppError::BadRequest(message)) if message.contains("Duplicate")
        ));

        let duplicate_case = vec!["2015mcke02".to_string(), "2015MCKE02".to_string()];
        assert!(matches!(
            validate_competitor_ids(&duplicate_case),
            Err(AppError::BadRequest(message)) if message.contains("Duplicate")
        ));
    }

    #[test]
    fn test_validate_request_constraints() {
        let start = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2025, 3, 1).unwrap();

        let ids = vec!["2015MCKE02".to_string()];
        let max_ids = vec!["2015MCKE02".to_string(); MAX_COMPETITORS];
        let too_many_ids = vec!["2015MCKE02".to_string(); MAX_COMPETITORS + 1];

        // Valid count (<= 32), half-life, and date range
        assert!(validate_request_constraints(&ids, start, end, 90.0).is_ok());
        assert!(validate_request_constraints(&max_ids, start, end, 90.0).is_ok());

        // Invalid: no competitors
        assert!(matches!(
            validate_request_constraints(&[], start, end, 90.0),
            Err(AppError::BadRequest(_))
        ));

        // Invalid: > 32 competitors
        assert!(validate_request_constraints(&too_many_ids, start, end, 90.0).is_err());

        // Invalid: half-life must be positive and finite
        for half_life in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(matches!(
                validate_request_constraints(&ids, start, end, half_life),
                Err(AppError::BadRequest(_))
            ));
        }

        // Invalid: date range too short (< 28 days)
        let short_end = NaiveDate::from_ymd_opt(2025, 1, 10).unwrap();
        assert!(validate_request_constraints(&ids, start, short_end, 90.0).is_err());

        // Invalid: date range too long
        let long_end = start.checked_add_months(Months::new(12 * 60)).unwrap();
        assert!(validate_request_constraints(&ids, start, long_end, 90.0).is_err());
    }

    #[test]
    fn test_validate_date_range() {
        let start = NaiveDate::from_ymd_opt(2025, 1, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2025, 1, 31).unwrap(); // 30 days

        assert!(validate_date_range(start, end, Some(28), Some(60)).is_ok());
        assert!(validate_date_range(start, end, Some(35), None).is_err());
        assert!(validate_date_range(start, end, None, Some(20)).is_err());
    }

    #[test]
    fn test_calculate_fetch_start() {
        let start = NaiveDate::from_ymd_opt(2025, 6, 15).unwrap();
        // 12 steps + 2 buffer = 14 months prior -> 2024-04-15
        let fetch_start = HistoryContext::calculate_fetch_start(start, 12);
        assert_eq!(fetch_start, NaiveDate::from_ymd_opt(2024, 4, 15).unwrap());
    }

    #[test]
    fn test_build_competitors_for_window_filters_results() {
        let d1 = NaiveDate::from_ymd_opt(2025, 1, 10).unwrap();
        let d2 = NaiveDate::from_ymd_opt(2025, 2, 10).unwrap();
        let d3 = NaiveDate::from_ymd_opt(2025, 3, 10).unwrap();

        let grouped_results = HashMap::from([(
            "2015MCKE02".to_string(),
            HashMap::from([
                (d1, vec![1000, 1100]),
                (d2, vec![900, 950]),
                (d3, vec![800]),
            ]),
        )]);
        let names_map = HashMap::from([(
            "2015MCKE02".to_string(),
            ("Nicholas McKee".to_string(), "US".to_string()),
        )]);

        let ctx = HistoryContext {
            event_type: EventType::Ao5,
            valid_ids: vec!["2015MCKE02".to_string()],
            names_map,
            grouped_results,
            half_life: 90.0,
        };

        let window_start = NaiveDate::from_ymd_opt(2025, 2, 1).unwrap();
        let window_end = NaiveDate::from_ymd_opt(2025, 2, 28).unwrap();
        let competitors = ctx.build_competitors_for_window(window_start, window_end);

        assert_eq!(competitors.len(), 1);
        assert_eq!(competitors[0].name, "Nicholas McKee");
        assert_eq!(competitors[0].country_iso2, "US");

        // Only d2 (2025-02-10) falls inside the window, so only its two
        // non-DNF results should contribute to the stats.
        let stats = competitors[0].stats.unwrap();
        assert_eq!(stats.num_non_dnf_results, 2);
    }

    fn test_context() -> CompetitorContext {
        let comp1 = Competitor::new(
            "P1".to_string(),
            "2020P101".to_string(),
            "US".to_string(),
            &[],
            30.0,
        );
        let comp2 = Competitor::new(
            "P2".to_string(),
            "2020P201".to_string(),
            "CA".to_string(),
            &[],
            30.0,
        );

        CompetitorContext {
            competitors: vec![comp1, comp2],
            event_type: EventType::Ao5,
        }
    }

    #[test]
    fn test_with_manual_entries() {
        let manual = vec![vec![1000, 1100], vec![900]];
        let updated = test_context().with_manual_entries(manual).unwrap();

        assert_eq!(updated.competitors[0].entered_results, vec![1000, 1100]);
        assert_eq!(updated.competitors[1].entered_results, vec![900]);

        // More entries than competitors.
        assert!(
            test_context()
                .with_manual_entries(vec![vec![1000], vec![900], vec![800]])
                .is_err()
        );

        // More attempts than the event format allows (Ao5 = 5).
        assert!(
            test_context()
                .with_manual_entries(vec![vec![1000; 6], vec![]])
                .is_err()
        );
    }
}
