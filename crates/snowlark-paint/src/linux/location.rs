// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The system's location service: none yet on Linux, so a [`Locator`] reports at once that there
//! is none.

use std::sync::Arc;

/// A position the service reported.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub latitude: f64,
    pub longitude: f64,
    /// Metres (95% confidence).
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    /// Degrees clockwise from true north.
    pub heading: Option<f64>,
    /// Metres per second.
    pub speed: Option<f64>,
    /// Milliseconds since the Unix epoch.
    pub timestamp: u64,
}

/// What a [`Locator`] reports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reading {
    Position(Position),
    /// Location is off for this program or for the system.
    Denied,
    /// The system has no location service.
    Unavailable,
}

/// What a reading goes to.
pub type Sink = Arc<dyn Fn(Reading) + Send + Sync>;

/// Reports that there is no location service.
pub struct Locator;

impl Locator {
    pub fn start(_high_accuracy: bool, sink: Sink) -> Locator {
        sink(Reading::Unavailable);
        Locator
    }

    pub fn set_high_accuracy(&self, _high_accuracy: bool) {}
}
