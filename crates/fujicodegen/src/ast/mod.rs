mod cameras;
mod dnf;
mod grammar;
mod options;
mod processors;
mod profile;
mod sensors;

pub use cameras::*;
pub use dnf::*;
pub use grammar::*;
pub use options::*;
pub use processors::*;
pub use profile::*;
pub use sensors::*;

use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fml {
    pub cameras: BTreeMap<String, Camera>,
    pub options: BTreeMap<String, FujiOption>,
    pub processors: BTreeMap<String, Processor>,
    pub profile: Profile,
    pub sensors: BTreeMap<String, Sensor>,
}
