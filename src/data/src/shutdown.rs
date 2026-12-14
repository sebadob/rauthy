use futures_util::future::BoxFuture;
use rauthy_error::ErrorResponse;
use std::fmt::Display;
use std::sync::{Mutex, OnceLock};
use tracing::{error, info};

static TX_SHUTDOWN: OnceLock<flume::Sender<()>> = OnceLock::new();

type ShutdownFn = Box<dyn FnOnce() -> BoxFuture<'static, Result<(), ErrorResponse>> + Send>;

/// Whatever must be shut down cleanly, in the order it was started.
static REGISTERED: Mutex<Vec<(&'static str, ShutdownFn)>> = Mutex::new(Vec::new());

/// Registers `shutdown` to shut down `name` cleanly before the process exits. Each module that
/// starts something calls it right after the start, for what it started.
///
/// [`run()`] calls the registered shutdowns in reverse order: what started last is shut down
/// first, before what it may depend on.
///
/// # Panics
///
/// If the registry lock is poisoned.
pub fn register<F, Fut>(name: &'static str, shutdown: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<(), ErrorResponse>> + Send + 'static,
{
    let shutdown: ShutdownFn = Box::new(move || Box::pin(shutdown()));
    REGISTERED
        .lock()
        .expect("shutdown registry lock")
        .push((name, shutdown));
}

/// Shuts down everything registered with [`register()`], in reverse order. Errors are only
/// logged, so the rest is shut down anyway. A second call finds nothing left to shut down.
///
/// # Panics
///
/// If the registry lock is poisoned.
pub async fn run() {
    let registered = std::mem::take(&mut *REGISTERED.lock().expect("shutdown registry lock"));
    for (name, shutdown) in registered.into_iter().rev() {
        info!("Shutting down {name}");
        if let Err(err) = shutdown().await {
            error!("Error shutting down {name}: {err}");
        }
    }
}

/// Registers the global shutdown handler. `DB::init()` calls it first, before it starts anything
/// that must be shut down cleanly.
///
/// Once the shutdown is triggered, [`run()`] shuts down whatever has been registered, and the
/// process exits with code 1. Without the clean shutdown, Hiqlite finds an unclean shutdown on
/// the next start and has to rebuild its state machine from the Raft log.
pub(crate) fn init() {
    let (tx, rx) = flume::bounded(1);
    if TX_SHUTDOWN.set(tx).is_err() {
        panic!("shutdown::init() must only be called once at startup");
    }

    tokio::spawn(async move {
        let _ = rx.recv_async().await;
        error!("Shutting down after a fatal error");
        run().await;
        std::process::exit(1);
    });
}

/// Logs `reason` as a fatal error and triggers the global shutdown. Use this instead of a
/// `panic!()` anywhere after `DB::init()`, also from sync code or a separate thread.
///
/// Before `DB::init()`, there is nothing to shut down, and the process exits right away.
pub fn trigger(reason: impl Display) {
    if let Some(tx) = TX_SHUTDOWN.get() {
        error!("FATAL: {reason}");
        // `try_send()` because only the first fatal error needs to start the shutdown
        let _ = tx.try_send(());
    } else {
        // logging may not be set up yet at this point
        eprintln!("FATAL: {reason}");
        std::process::exit(1);
    }
}

/// Same as [`trigger()`], but waits for the shutdown to end the process, so the caller never
/// continues.
pub async fn fatal(reason: impl Display) -> ! {
    trigger(reason);
    loop {
        std::future::pending::<()>().await;
    }
}
