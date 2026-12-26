use argon2::{Algorithm, Argon2, PasswordHash, PasswordHasher, PasswordVerifier, Version};
use rauthy_error::{ErrorResponse, ErrorResponseType};
use rauthy_metrics::{
    PASSWORD_HASH_AWAIT_WARN, PASSWORD_HASH_DURATION, PASSWORD_HASHED, PASSWORD_VERIFIED,
};
use std::sync::OnceLock;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::Instant;
use tracing::{debug, error, warn};
use zeroize::Zeroize;

pub static ARGON2_PARAMS: OnceLock<argon2::Params> = OnceLock::new();
pub static HASH_AWAIT_WARN_TIME: OnceLock<Duration> = OnceLock::new();
pub static HASH_SEMAPHORE: OnceLock<Semaphore> = OnceLock::new();

pub async fn hash_password(plain_text: String) -> Result<String, ErrorResponse> {
    let permit = acquire_hash_permit().await;

    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        hash_password_blocking(plain_text)
    })
    .await
    .map_err(|err| ErrorResponse::new(ErrorResponseType::Internal, err.to_string()))
}

pub async fn compare_passwords(plain_text: String, hash: String) -> Result<bool, ErrorResponse> {
    let permit = acquire_hash_permit().await;

    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        compare_passwords_blocking(plain_text, &hash)
    })
    .await
    .map_err(|err| ErrorResponse::new(ErrorResponseType::Internal, err.to_string()))
}

async fn acquire_hash_permit() -> SemaphorePermit<'static> {
    let start = Instant::now();

    let permit = HASH_SEMAPHORE
        .get()
        .expect("hash semaphore is initialized at startup")
        .acquire()
        .await
        .expect("hash semaphore is never closed");

    let elapsed = start.elapsed();
    if elapsed >= *HASH_AWAIT_WARN_TIME.get().unwrap() {
        PASSWORD_HASH_AWAIT_WARN.fetch_add(1, Ordering::Relaxed);
        warn!(
            "Password hash permit await time of {} ms exceeded. You may need to adjust your password hashing settings.",
            elapsed.as_millis()
        );
    }
    permit
}

fn hash_password_blocking(mut plain_text: String) -> String {
    debug!("Starting password hash on {:?}", thread::current());

    let start = Instant::now();
    let argon2 = Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        (*ARGON2_PARAMS.get().unwrap()).clone(),
    );
    let hash = argon2
        .hash_password(plain_text.as_bytes())
        .expect("Error hashing the Password")
        .to_string();
    PASSWORD_HASH_DURATION.record(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX));
    PASSWORD_HASHED.fetch_add(1, Ordering::Relaxed);

    plain_text.as_mut().zeroize();

    debug!("Finished with password hash on {:?}", thread::current());
    hash
}

fn compare_passwords_blocking(mut plain_text: String, hash: &str) -> bool {
    debug!("Starting password compare on {:?}", thread::current());

    let mut is_match = false;

    match PasswordHash::new(hash) {
        Ok(parsed_hash) => {
            let start = Instant::now();
            is_match = Argon2::default()
                .verify_password(plain_text.as_bytes(), &parsed_hash)
                .is_ok();
            PASSWORD_HASH_DURATION
                .record(u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX));
            // Verification recomputes the hash internally, so it counts as hashing work too.
            PASSWORD_HASHED.fetch_add(1, Ordering::Relaxed);
            if is_match {
                PASSWORD_VERIFIED.fetch_add(1, Ordering::Relaxed);
            }
            plain_text.as_mut().zeroize();
        }
        Err(err) => {
            error!("Error parsing the original password hash: {err}");
        }
    }

    debug!("Finished with password compare on {:?}", thread::current());
    is_match
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[tokio::test]
    #[ignore = "CPU-intensive Argon2 timing test"]
    async fn test_limiter() {
        let argon2_params = argon2::Params::new(32768, 3, 2, None).unwrap();
        let _ = ARGON2_PARAMS.set(argon2_params);
        let _ = HASH_SEMAPHORE.set(Semaphore::new(1));
        let _ = HASH_AWAIT_WARN_TIME.set(Duration::from_secs(100));

        // hash the password once to get the base time
        // get base time taken to hash a single password
        let plain = "SuperRandom1337";

        let start = Instant::now();
        hash_password(plain.to_string()).await.unwrap();
        let mut time_taken = start.elapsed().as_millis();

        for _ in 0..2 {
            let start = Instant::now();
            hash_password(plain.to_string()).await.unwrap();
            time_taken += start.elapsed().as_millis();
            time_taken /= 2;
        }
        println!("time_taken: {time_taken}");

        // now do the same with 3 concurrent hashes
        let start = Instant::now();
        let handle_1 = tokio::spawn(async { hash_password(plain.to_string()).await.unwrap() });
        let handle_2 = tokio::spawn(async { hash_password(plain.to_string()).await.unwrap() });
        let handle_3 = tokio::spawn(async { hash_password(plain.to_string()).await.unwrap() });
        // await all 3 handles
        handle_1.await.unwrap();
        handle_2.await.unwrap();
        handle_3.await.unwrap();
        let time_taken_concurrent = start.elapsed().as_millis();

        // since the semaphore has only 1 permit, the time for 3 concurrent hashes should be about
        // 3 times the first time_taken.
        // Allow margin of error of 15%
        let time_taken_85_percent = time_taken * 85 / 100;
        assert!(time_taken_concurrent > 3 * time_taken_85_percent);
    }
}
