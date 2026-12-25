//! Shared configuration for the two trusted Rust processes. No secret DTO.
use std::env;

pub const PRIVATE_HOST: &str = "10.89.76.10";
pub const PRIVATE_REDIS: &str = "redis://10.89.77.11:6379/";

pub fn private_network() -> Result<bool, &'static str> {
    match env::var("REDRUST_NETWORK") {
        Err(env::VarError::NotPresent) => Ok(false),
        Ok(value) if value == "local" => Ok(false),
        Ok(value) if value == "private" => Ok(true),
        _ => Err("REDRUST_NETWORK must be local or private"),
    }
}

pub fn token(private: bool) -> Result<Option<String>, &'static str> {
    let value = match (
        env::var_os("REDRUST_WORKER_TOKEN"),
        env::var_os("REDRUST_WORKER_TOKEN_FILE"),
    ) {
        (None, None) if !private => return Ok(None),
        (None, None) => return Err("private networking requires a worker token"),
        (Some(_), Some(_)) => return Err("configure only one worker token source"),
        (Some(s), None) => s.into_string().map_err(|_| "invalid worker token")?,
        (None, Some(path)) => std::fs::read_to_string(path)
            .map_err(|_| "cannot read worker token file")?
            .trim_end()
            .to_owned(),
    };
    if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected a 32-byte random worker token encoded as 64 hex characters");
    }
    Ok(Some(value))
}
