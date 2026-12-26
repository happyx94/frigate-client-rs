//! Lists the last hour of events and saves a snapshot of each.
//!
//!     FRIGATE_URL=http://frigate.local:5000 cargo run --example recent_events
//!
//! For the authenticated port, also set FRIGATE_USER and FRIGATE_PASSWORD.

use frigate_client::{Client, EventsQuery, SnapshotOptions, Timestamp};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("FRIGATE_URL").unwrap_or_else(|_| "http://localhost:5000".into());
    let mut builder = Client::builder(url);
    if let (Ok(user), Ok(password)) = (
        std::env::var("FRIGATE_USER"),
        std::env::var("FRIGATE_PASSWORD"),
    ) {
        builder = builder.login(user, password);
    }
    let frigate = builder.build()?;
    println!("Frigate {}", frigate.version().await?);

    let q = EventsQuery::new()
        .after(Timestamp::now().offset(-3600.0))
        .limit(20);
    for ev in frigate.events(&q).await? {
        let secs = ev.duration().map(|d| d.as_secs_f64()).unwrap_or_default();
        println!(
            "{} {:<10} {:<12} {:>6.1}s",
            ev.id, ev.label, ev.camera, secs
        );
        if ev.has_snapshot {
            let jpg = frigate
                .event_snapshot(&ev.id, &SnapshotOptions::new().bounding_box(true))
                .await?;
            std::fs::write(format!("{}.jpg", ev.id.replace(['/', '\\'], "_")), &jpg)?;
        }
    }
    Ok(())
}
