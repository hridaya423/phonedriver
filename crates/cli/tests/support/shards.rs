use proptest::prelude::*;
use proptest::test_runner::{TestCaseResult, TestRunner};

/// Runs `config.cases` cases of one property on `shards` threads, which wait out their fake phones side by side.
pub fn in_shards<S: Strategy>(
    shards: u32,
    mut config: ProptestConfig,
    strategy: impl Fn() -> S + Sync,
    test: impl Fn(S::Value) -> TestCaseResult + Sync,
) where
    S::Value: Send,
{
    config.cases = config.cases.div_ceil(shards);
    std::thread::scope(|scope| {
        let running: Vec<_> = (0..shards)
            .map(|_| {
                let config = config.clone();
                scope.spawn(|| TestRunner::new(config).run(&strategy(), &test))
            })
            .collect();
        for shard in running {
            match shard.join() {
                Ok(outcome) => outcome.unwrap_or_else(|failure| panic!("{failure}")),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
    });
}

pub fn run_paused<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap()
        .block_on(f)
}
