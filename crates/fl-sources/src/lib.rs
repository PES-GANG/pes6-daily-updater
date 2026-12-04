//! Data sources: HTTP client, scrape models, FotMob and the other providers.

pub mod besoccer;
pub mod dates;
pub mod flashscore_lineups;
pub mod fotmob;
pub mod http;
pub mod leagues;
pub mod lineup_consensus;
mod lenient;
pub mod model;
pub mod reconcile;
pub mod soccerway;
pub mod sofascore;
pub mod sofascore_lineups;
pub mod sortitoutsi;
pub mod supplemental;
pub mod tactics;
pub mod team_index;
pub mod transfermarkt;
pub mod wikipedia;

#[cfg(test)]
mod parity_fotmob;

#[cfg(test)]
mod test_support;

#[cfg(test)]
mod live_smoke;

#[cfg(test)]
mod live_lineups;
