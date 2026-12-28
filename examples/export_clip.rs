//! Exports the last minute of a camera, saves the MP4 and deletes the export.
//!
//!     FRIGATE_URL=http://frigate.local:5000 cargo run --example export_clip -- front_door
//!
//! Deleting needs an admin; the internal port 5000 is one.

use std::io::Write;
use std::time::Duration;

use frigate_client::{Client, ExportOptions, Timestamp};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("FRIGATE_URL").unwrap_or_else(|_| "http://localhost:5000".into());
    let camera = std::env::args().nth(1).ok_or("usage: export_clip CAMERA")?;
    let frigate = Client::new(&url)?;

    let end = Timestamp::now();
    let opts = ExportOptions::new().name("export_clip example");
    let id = frigate
        .start_export(&camera, end.offset(-60.0), end, &opts)
        .await?;
    let export = frigate
        .wait_for_export(&id, Duration::from_secs(1), Duration::from_secs(300))
        .await?;

    let path = format!("{id}.mp4");
    let mut file = std::fs::File::create(&path)?;
    let mut mp4 = frigate.export_video(&export).await?;
    while let Some(chunk) = mp4.chunk().await? {
        file.write_all(&chunk)?;
    }
    println!("saved {path}");
    frigate.delete_export(&id).await?;
    Ok(())
}
