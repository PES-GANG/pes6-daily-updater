//! PES 6 PC Option File (`KONAMI-WIN32PES6OPT`) binary reader, editor, and validator.

pub mod club;
pub mod constants;
pub mod crypto;
pub mod formation;
pub mod league;
pub mod nationality;
pub mod option_file;
pub mod player;
pub mod real_lineup;
pub mod squad;

pub use club::{CLUB_TOTAL, Pes6Club};
pub use constants::OF_BYTE_LENGTH;
pub use league::{Pes6LeagueClub, Pes6LeagueGroup};
pub use nationality::{NATION_FREE, NATIONS, nation_name, parse_nation_id};
pub use option_file::{OptionFile, Pes6ClubSlotPreview, SaveError};
pub use player::{NewPlayerSpec, Pes6Player, Pes6Position, PlayerBioUpdate, StatsAdjustment};
pub use squad::SquadEntry;
