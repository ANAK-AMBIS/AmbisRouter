//! Log server untuk halaman Console Log: baris yang sama dengan di terminal, disimpan di memori.

use std::collections::VecDeque;
use std::fmt::{Debug, Write};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::broadcast;
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, Layer};

const KEEP: usize = 1000;

#[derive(Clone, Debug, Serialize)]
pub struct Line {
    pub id: u64,
    pub ts: u64,
    pub level: &'static str,
    pub text: String,
}

struct Log {
    lines: Mutex<(u64, VecDeque<Line>)>,
    live: broadcast::Sender<Line>,
}

fn log() -> &'static Log {
    static LOG: OnceLock<Log> = OnceLock::new();
    LOG.get_or_init(|| Log { lines: Default::default(), live: broadcast::channel(256).0 })
}

pub fn push(level: &'static str, text: String) {
    let log = log();
    let mut lines = log.lines.lock().unwrap_or_else(|e| e.into_inner());
    lines.0 += 1;
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let line = Line { id: lines.0, ts, level, text };
    if lines.1.len() == KEEP {
        lines.1.pop_front();
    }
    lines.1.push_back(line.clone());
    let _ = log.live.send(line);
}

/// Baris yang tersimpan dan baris berikutnya, tanpa celah di antaranya.
pub fn follow() -> (Vec<Line>, broadcast::Receiver<Line>) {
    let log = log();
    let lines = log.lines.lock().unwrap_or_else(|e| e.into_inner());
    (lines.1.iter().cloned().collect(), log.live.subscribe())
}

pub fn clear() {
    log().lines.lock().unwrap_or_else(|e| e.into_inner()).1.clear();
}

/// Pasang di samping pencetak terminal.
pub struct Capture;

impl<S: Subscriber> Layer<S> for Capture {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut text = Text::default();
        event.record(&mut text);
        push(event.metadata().level().as_str(), text.message + &text.fields);
    }
}

#[derive(Default)]
struct Text {
    message: String,
    fields: String,
}

impl Visit for Text {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        let _ = match field.name() {
            "message" => write!(self.message, "{value:?}"),
            name => write!(self.fields, " {name}={value:?}"),
        };
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.record_debug(field, &format_args!("{value}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracing_subscriber::prelude::*;

    #[test]
    fn events_are_kept_and_followed() {
        let (_, mut live) = follow();
        let subscriber = tracing_subscriber::registry().with(Capture);
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(provider = "openai", status = 429, "percobaan {}", "gagal");
        });
        let line = std::iter::from_fn(|| live.try_recv().ok()).find(|l| l.text.starts_with("percobaan")).unwrap();
        assert_eq!((line.level, line.text.as_str()), ("WARN", "percobaan gagal provider=openai status=429"));
        assert!(follow().0.iter().any(|l| l.id == line.id));
        for i in 0..KEEP + 5 {
            push("INFO", i.to_string());
        }
        assert_eq!(follow().0.len(), KEEP);
    }
}
