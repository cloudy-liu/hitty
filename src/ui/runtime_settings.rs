//! Local runtime setup stays asynchronous and belongs to the open Settings
//! view. Closing that view or choosing built-in cancels a pending enable.

use crate::{core::config::Config, ui::app::HittyApp};
use gpui::Context;
use hitty_core::daemon::hc_runtime::{
    self, Availability, FailureKind, PreparedRuntime, Progress, RuntimeManager, SetupError,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(crate) struct RuntimeSettings {
    pub availability: Option<Availability>,
    pub progress: Option<Progress>,
    pub failure: Option<SetupError>,
    pub cancel: Arc<AtomicBool>,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        Self {
            availability: None,
            progress: None,
            failure: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Drop for RuntimeSettings {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum Update {
    Progress(Progress),
    Finished(Result<PreparedRuntime, SetupError>),
}

impl HittyApp {
    pub(crate) fn refresh_hc_runtime(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = self.active_settings_mut() else {
            return;
        };
        if settings.hc_runtime.progress.is_some() {
            return;
        }
        settings.hc_runtime.cancel.store(true, Ordering::Relaxed);
        settings.hc_runtime.cancel = Arc::new(AtomicBool::new(false));
        settings.hc_runtime.failure = None;
        settings.hc_runtime.availability = None;
        let cancel = settings.hc_runtime.cancel.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async {
                    RuntimeManager::for_current_profile().map(|manager| manager.discover())
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                let Some(settings) = app.active_settings_mut() else {
                    return;
                };
                if !Arc::ptr_eq(&cancel, &settings.hc_runtime.cancel)
                    || cancel.load(Ordering::Relaxed)
                {
                    return;
                }
                match result {
                    Ok(availability) => settings.hc_runtime.availability = Some(availability),
                    Err(error) => settings.hc_runtime.failure = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn enable_hc_runtime(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = self.active_settings_mut() else {
            return;
        };
        if settings.hc_runtime.progress.is_some() {
            return;
        }
        settings.hc_runtime.cancel.store(true, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        settings.hc_runtime.cancel = cancel.clone();
        settings.hc_runtime.progress = Some(Progress::Checking);
        settings.hc_runtime.failure = None;
        let proxy = cx.global::<Config>().http_proxy.clone();
        let (sender, receiver) = smol::channel::unbounded();
        let worker_cancel = cancel.clone();
        cx.background_executor()
            .spawn(async move {
                let result = RuntimeManager::for_current_profile().and_then(|manager| {
                    let fetcher =
                        hitty_core::daemon::install::download::HttpsFetcher::new(proxy.as_deref());
                    manager.prepare(
                        |url, progress| fetcher.get_cancellable(url, progress),
                        &worker_cancel,
                        &|progress| {
                            let _ = sender.try_send(Update::Progress(progress));
                        },
                    )
                });
                let _ = sender.try_send(Update::Finished(result));
            })
            .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(update) = receiver.recv().await {
                let finished = matches!(&update, Update::Finished(_));
                let result = this.update(cx, |app, cx| {
                    let Some(settings) = app.active_settings_mut() else {
                        return;
                    };
                    if !Arc::ptr_eq(&cancel, &settings.hc_runtime.cancel)
                        || cancel.load(Ordering::Relaxed)
                    {
                        return;
                    }
                    match update {
                        Update::Progress(progress) => settings.hc_runtime.progress = Some(progress),
                        Update::Finished(result) => {
                            settings.hc_runtime.progress = None;
                            match result {
                                Ok(ready) => {
                                    settings.hc_runtime.availability =
                                        Some(Availability::Compatible(ready.runtime().clone()));
                                    if let Err(error) =
                                        ready.activate(&mut cx.global_mut::<Config>().0)
                                    {
                                        settings.hc_runtime.failure = Some(SetupError {
                                            kind: FailureKind::Installation,
                                            detail: error.to_string(),
                                        });
                                    }
                                }
                                Err(error) => settings.hc_runtime.failure = Some(error),
                            }
                        }
                    }
                    cx.notify();
                });
                if result.is_err() || finished {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn cancel_hc_setup(&mut self, cx: &mut Context<Self>) {
        if let Some(settings) = self.active_settings_mut() {
            settings.hc_runtime.cancel.store(true, Ordering::Relaxed);
            settings.hc_runtime.cancel = Arc::new(AtomicBool::new(false));
            settings.hc_runtime.progress = None;
        }
        self.refresh_hc_runtime(cx);
    }

    pub(crate) fn use_builtin_runtime(&mut self, cx: &mut Context<Self>) {
        self.cancel_hc_setup(cx);
        if let Err(error) = hc_runtime::select_builtin(&mut cx.global_mut::<Config>().0) {
            if let Some(settings) = self.active_settings_mut() {
                settings.hc_runtime.failure = Some(SetupError {
                    kind: FailureKind::Installation,
                    detail: error.to_string(),
                });
            }
        }
        cx.notify();
    }
}
