// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The system's location service (Windows.Devices.Geolocation): a [`Locator`] reports the
//! device's position each time it changes by a metre or more, or why there is none (the user
//! turned location off for this program or the whole system; the service is missing).

use std::sync::{mpsc, Arc};

use windows::Devices::Geolocation::{
    GeolocationAccessStatus, Geolocator, PositionAccuracy, PositionChangedEventArgs,
    PositionStatus, StatusChangedEventArgs,
};
use windows::Foundation::TypedEventHandler;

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

/// What a reading goes to. Called on a thread of the system's.
pub type Sink = Arc<dyn Fn(Reading) + Send + Sync>;

/// What the locator's thread is told.
enum Command {
    HighAccuracy(bool),
}

/// Reports the device's position to its sink until dropped. The system is asked on a thread of
/// its own, a member of the process's multithreaded COM apartment (the system's events and
/// asynchronous answers arrive through it), which keeps the locator's event registrations until
/// the locator is dropped; so a first use that asks the user for consent never holds the caller
/// up.
pub struct Locator {
    commands: Option<mpsc::Sender<Command>>,
}
/// The `DateTime` epoch (1601-01-01) in 100 ns ticks before the Unix epoch.
const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;

fn position_of(args: &PositionChangedEventArgs) -> windows_core::Result<Position> {
    let coordinate = args.Position()?.Coordinate()?;
    let point = coordinate.Point()?.Position()?;
    let optional = |r: windows_core::Result<windows::Foundation::IReference<f64>>| {
        r.ok()
            .and_then(|v| v.Value().ok())
            .filter(|v| v.is_finite())
    };
    let ticks = coordinate.Timestamp()?.UniversalTime;
    Ok(Position {
        latitude: point.Latitude,
        longitude: point.Longitude,
        accuracy: coordinate.Accuracy()?,
        altitude: optional(coordinate.Altitude()),
        altitude_accuracy: optional(coordinate.AltitudeAccuracy()),
        heading: optional(coordinate.Heading()),
        speed: optional(coordinate.Speed()),
        timestamp: (ticks.saturating_sub(UNIX_EPOCH_TICKS).max(0) / 10_000) as u64,
    })
}

fn accuracy(high: bool) -> PositionAccuracy {
    if high {
        PositionAccuracy::High
    } else {
        PositionAccuracy::Default
    }
}

impl Locator {
    /// Starts reading: with the service's best accuracy (`high_accuracy`, which may turn on
    /// satellite positioning), else its default.
    pub fn start(high_accuracy: bool, sink: Sink) -> Locator {
        let (tx, rx) = mpsc::channel();
        let on_thread = sink.clone();
        let spawned = std::thread::Builder::new()
            .name("location".into())
            .spawn(move || {
                crate::com::ensure();
                if let Err(reading) = Locator::run(high_accuracy, on_thread.clone(), rx) {
                    on_thread(reading);
                }
            });
        if spawned.is_err() {
            // (no thread: as a missing service)
            sink(Reading::Unavailable);
        }
        Locator { commands: Some(tx) }
    }

    /// The thread's work: the system's consent, then the locator's events until the locator is
    /// dropped (its commands' sender with it).
    fn run(
        high_accuracy: bool,
        sink: Sink,
        commands: mpsc::Receiver<Command>,
    ) -> Result<(), Reading> {
        let access = Geolocator::RequestAccessAsync()
            .and_then(|op| op.join())
            .map_err(|_| Reading::Unavailable)?;
        if access != GeolocationAccessStatus::Allowed {
            return Err(Reading::Denied);
        }
        let geolocator = Geolocator::new().map_err(|_| Reading::Unavailable)?;
        let _ = geolocator.SetDesiredAccuracy(accuracy(high_accuracy));
        let _ = geolocator.SetMovementThreshold(1.0);
        let to = sink.clone();
        let position = geolocator
            .PositionChanged(
                &TypedEventHandler::<Geolocator, PositionChangedEventArgs>::new(move |_, args| {
                    // (a reading the service cannot describe is dropped)
                    if let Ok(p) = args.ok().and_then(position_of) {
                        to(Reading::Position(p));
                    }
                    Ok(())
                }),
            )
            .map_err(|_| Reading::Unavailable)?;
        let status = geolocator.StatusChanged(&TypedEventHandler::<
            Geolocator,
            StatusChangedEventArgs,
        >::new(move |_, args| {
            match args.ok().and_then(|a| a.Status()) {
                Ok(PositionStatus::Disabled) => sink(Reading::Denied),
                Ok(PositionStatus::NotAvailable) => sink(Reading::Unavailable),
                // (initializing, no data yet, ready: positions follow, or the page's
                // timeout ends the wait)
                _ => {}
            }
            Ok(())
        }));
        if let Ok(status) = &status {
            while let Ok(Command::HighAccuracy(high)) = commands.recv() {
                let _ = geolocator.SetDesiredAccuracy(accuracy(high));
            }
            let _ = geolocator.RemoveStatusChanged(*status);
        }
        let _ = geolocator.RemovePositionChanged(position);
        status.map(|_| ()).map_err(|_| Reading::Unavailable)
    }

    /// Asks for the service's best accuracy, or its default.
    pub fn set_high_accuracy(&self, high_accuracy: bool) {
        if let Some(tx) = &self.commands {
            let _ = tx.send(Command::HighAccuracy(high_accuracy));
        }
    }
}

impl Drop for Locator {
    fn drop(&mut self) {
        // (the thread unregisters its events and ends)
        self.commands.take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The system's answer, whatever it is (this machine's location settings decide it): run by
    /// hand with `--ignored --nocapture`.
    #[test]
    #[ignore]
    fn the_locator_reports_something() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let _l = Locator::start(
            false,
            Arc::new(move |r| {
                let _ = tx.lock().unwrap().send(r);
            }),
        );
        let r = rx.recv_timeout(std::time::Duration::from_secs(20));
        println!("reading: {r:?}");
        assert!(r.is_ok());
    }
}
