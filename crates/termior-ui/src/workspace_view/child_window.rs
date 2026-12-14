//! Coalesce rapid open requests while the platform creates a Kit Root.
//! Retain only a weak content handle after opening so closing releases all state.
use super::*;
use futures::FutureExt;

type Opened<V> = (AnyWindowHandle, gpui::WeakEntity<V>);
pub(super) struct ChildWindow<V: 'static>(future::Shared<Task<Option<Opened<V>>>>);

impl<V: 'static> Clone for ChildWindow<V> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<V: Render> ChildWindow<V> {
    pub(super) fn open(
        options: gpui::WindowOptions,
        cx: &mut Context<WorkspaceView>,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
        on_open: impl FnOnce(&mut WorkspaceView, gpui::Result<Entity<V>>, &mut Context<WorkspaceView>)
            + 'static,
    ) -> Self {
        let opening = gpui::open_window(options, cx, build);
        let task = cx.spawn(async move |workspace, cx| {
            let result = opening.await;
            let weak = result
                .as_ref()
                .ok()
                .map(|(handle, view)| (*handle, view.downgrade()));
            let _ = workspace.update(cx, |ws, cx| on_open(ws, result.map(|(_, view)| view), cx));
            weak
        });
        Self(task.shared())
    }

    pub(super) fn live(&self, cx: &App) -> bool {
        match self.0.peek() {
            None => true,
            Some(None) => false,
            Some(Some((handle, _))) => cx.windows().contains(handle),
        }
    }

    pub(super) async fn ready(self) -> Option<Opened<V>> {
        self.0.await
    }

    pub(super) fn activate(&self, cx: &mut App) {
        let opening = self.clone();
        cx.spawn(async move |cx| {
            if let Some((handle, _)) = opening.ready().await {
                let _ = handle.update(cx, |_, window, cx| {
                    cx.activate(false);
                    window.activate_window();
                });
            }
        })
        .detach();
    }

    pub(super) fn update(
        &self,
        cx: &mut App,
        edit: impl FnOnce(&mut V, &mut Context<V>) + 'static,
    ) {
        let opening = self.clone();
        cx.spawn(async move |cx| {
            if let Some((_, view)) = opening.ready().await {
                let _ = view.update(cx, edit);
            }
        })
        .detach();
    }

    #[cfg(test)]
    pub(super) fn handle(&self) -> AnyWindowHandle {
        self.0.peek().unwrap().as_ref().unwrap().0
    }
}
