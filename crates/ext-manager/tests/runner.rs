use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use craft_ext_manager::fake::FakeBackend;
use craft_ext_manager::*;

fn started(backend: FakeBackend) -> (Runner, Model, Receiver<()>) {
    let (woke, wakes) = channel();
    let runner = Runner::start(Box::new(backend), move || {
        let _ = woke.send(());
    })
    .unwrap();
    (runner, Model::new(Scope::App { id: "effectcraft".into(), version: "1.0.0".into() }), wakes)
}

fn woken(wakes: &Receiver<()>) {
    wakes.recv_timeout(Duration::from_secs(30)).expect("the runner wakes the host");
}

fn catalogue() -> FakeBackend {
    FakeBackend { catalogue: Some(vec![FakeBackend::card("acme.grain", "Grain", "1.0.0")]), ..FakeBackend::default() }
}

#[test]
fn a_job_finished_on_the_thread_is_applied_by_the_next_advance_and_wakes_once() {
    let (runner, mut model, wakes) = started(catalogue());
    let mut effects = model.apply(Action::Refresh);
    effects.push(Effect::PickFile);
    assert_eq!(runner.run(effects), [Effect::PickFile]);
    woken(&wakes);
    assert!(model.busy() && *model.catalogue() == CatalogueState::Loading);
    assert_eq!(runner.advance(&mut model), []);
    assert!(!model.busy() && matches!(model.catalogue(), CatalogueState::Ready(cards) if cards.len() == 1));
    assert_eq!(runner.advance(&mut model), []);
    drop(runner);
    assert_eq!(wakes.iter().count(), 0);
}

#[test]
fn jobs_run_in_order_and_each_result_asks_for_the_next() {
    let (runner, mut model, wakes) = started(catalogue());
    assert!(runner.run(model.apply(Action::Install("acme.grain".into()))).is_empty());
    woken(&wakes);
    assert!(runner.run(runner.advance(&mut model)).is_empty());
    woken(&wakes);
    assert!(runner.run(runner.advance(&mut model)).is_empty());
    assert_eq!(model.installed().len(), 1);
    assert_eq!(model.selected(), Some("acme.grain"));
}

#[test]
fn a_store_changed_elsewhere_is_reloaded_once() {
    let backend = catalogue();
    let generation = backend.generation.clone();
    let (runner, mut model, wakes) = started(backend);
    runner.run(model.apply(Action::Refresh));
    woken(&wakes);
    runner.advance(&mut model);
    generation.fetch_add(1, Ordering::SeqCst);
    woken(&wakes);
    let reload = runner.advance(&mut model);
    assert_eq!(reload, [Effect::Work(Job::Load)]);
    runner.run(reload);
    woken(&wakes);
    assert_eq!(runner.advance(&mut model), []);
    drop(runner);
    assert_eq!(wakes.iter().count(), 0);
}
