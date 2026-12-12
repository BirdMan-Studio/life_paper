fn main() -> anyhow::Result<()> {
    println!(
        "{}",
        serde_json::to_string(&server::terrain_preview::export()?)?
    );
    Ok(())
}
