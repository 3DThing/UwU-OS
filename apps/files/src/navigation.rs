//! Directory navigation is committed only after a successful read.
use gio::prelude::FileExt;

pub(super) enum Navigation {
    Visit,
    History(usize),
    Reload,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> gio::File {
        gio::File::for_path(format!("/tmp/uwu-navigation-test/{name}"))
    }

    fn finish(history: &mut History, navigation: Navigation, target: &gio::File) -> View {
        let request = history.begin(navigation);
        history
            .finish(request, target, Ok::<_, ()>(()))
            .unwrap()
            .unwrap()
            .0
    }

    #[test]
    fn navigation_preserves_history_on_error_and_discards_forward_branch_on_visit() {
        let (a, b, c, d) = (file("a"), file("b"), file("c"), file("d"));
        let mut history = History::new(a.clone());
        let view = finish(&mut history, Navigation::Visit, &a);
        assert!(view.same && !view.back && !view.forward);
        assert!(history.step(-1).is_none());
        finish(&mut history, Navigation::Visit, &b);
        finish(&mut history, Navigation::Visit, &c);
        assert!(history.step(1).is_none());
        let (target, navigation) = history.step(-1).unwrap();
        let view = finish(&mut history, navigation, &target);
        assert!(history.current().equal(&b) && view.back && view.forward);
        let request = history.begin(Navigation::Visit);
        assert!(
            history
                .finish(request, &d, Err::<(), _>("failed"))
                .unwrap()
                .is_err()
        );
        assert!(history.current().equal(&b));
        assert!(history.step(1).unwrap().0.equal(&c));
        let view = finish(&mut history, Navigation::Reload, &b);
        assert!(view.same && view.forward);
        let (target, navigation) = history.step(1).unwrap();
        finish(&mut history, navigation, &target);
        assert!(history.current().equal(&c));
        let (target, navigation) = history.step(-1).unwrap();
        finish(&mut history, navigation, &target);
        finish(&mut history, Navigation::Visit, &d);
        assert!(history.current().equal(&d) && history.step(1).is_none());
    }

    #[test]
    fn stale_cancelled_and_duplicate_results_do_not_change_navigation() {
        let (a, b, c) = (file("a"), file("b"), file("c"));
        let mut history = History::new(a.clone());
        let first = finish(&mut history, Navigation::Visit, &a).request;
        let stale = history.begin(Navigation::Visit);
        let current = history.begin(Navigation::Visit);
        assert!(
            history
                .finish(stale, &b, Err::<(), _>("late error"))
                .is_none()
        );
        assert!(
            history
                .finish(current, &c, Ok::<_, ()>(()))
                .unwrap()
                .is_ok()
        );
        assert!(history.finish(stale, &b, Ok::<_, ()>(())).is_none());
        assert!(history.finish(current, &c, Ok::<_, ()>(())).is_none());
        assert!(history.current().equal(&c));
        let again = finish(&mut history, Navigation::Visit, &a).request;
        assert!(!history.displays(first) && history.displays(again));
        let cancelled = history.begin(Navigation::Visit);
        history.cancel();
        assert!(history.finish(cancelled, &b, Ok::<_, ()>(())).is_none());
        assert!(history.current().equal(&a) && history.displays(again));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Request(u64);

pub(super) struct View {
    pub same: bool,
    pub back: bool,
    pub forward: bool,
    pub request: Request,
}

pub(super) struct History {
    locations: Vec<gio::File>,
    position: usize,
    generation: u64,
    pending: Option<(Request, Navigation)>,
    displayed: Option<Request>,
}

impl History {
    pub fn new(home: gio::File) -> Self {
        Self {
            locations: vec![home],
            position: 0,
            generation: 0,
            pending: None,
            displayed: None,
        }
    }

    pub fn current(&self) -> &gio::File {
        &self.locations[self.position]
    }

    pub fn step(&self, offset: isize) -> Option<(gio::File, Navigation)> {
        let index = self.position.checked_add_signed(offset)?;
        Some((
            self.locations.get(index)?.clone(),
            Navigation::History(index),
        ))
    }

    pub fn begin(&mut self, navigation: Navigation) -> Request {
        self.generation = self.generation.wrapping_add(1);
        let request = Request(self.generation);
        self.pending = Some((request, navigation));
        request
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    pub fn displays(&self, request: Request) -> bool {
        self.displayed == Some(request)
    }

    // None means a later request owns the job handle and the monitor.
    // An accepted failure leaves the displayed directory and history intact.
    pub fn finish<T, E>(
        &mut self,
        request: Request,
        file: &gio::File,
        result: Result<T, E>,
    ) -> Option<Result<(View, T), E>> {
        if self.pending.as_ref()?.0 != request {
            return None;
        }
        let (_, navigation) = self.pending.take()?;
        Some(result.map(|entries| {
            let same = self.current().equal(file);
            match navigation {
                Navigation::Visit if !same => {
                    self.locations.truncate(self.position + 1);
                    self.locations.push(file.clone());
                    self.position += 1;
                }
                Navigation::History(index) => self.position = index,
                _ => {}
            }
            self.displayed = Some(request);
            let view = View {
                same,
                back: self.position > 0,
                forward: self.position + 1 < self.locations.len(),
                request,
            };
            (view, entries)
        }))
    }
}
