//! XdndStatus carries no position or sequence number. Allow one outstanding
//! XdndPosition per target and coalesce motion until its reply arrives.
#[derive(Default)]
pub(super) struct Positions {
    queued: Option<u32>,
    waiting: bool,
    accepted: Option<bool>,
}

impl Positions {
    pub(super) fn queue(&mut self, x: i16, y: i16) {
        self.queued = Some(((x as u16 as u32) << 16) | y as u16 as u32);
        self.accepted = None;
    }

    pub(super) fn next_position(&mut self) -> Option<u32> {
        if self.waiting {
            return None;
        }
        let xy = self.queued.take()?;
        self.waiting = true;
        Some(xy)
    }

    pub(super) fn acknowledge(&mut self, accepted: bool) {
        if self.waiting {
            self.waiting = false;
            if self.queued.is_none() {
                self.accepted = Some(accepted);
            }
        }
    }

    pub(super) fn accepted(&self) -> Option<bool> {
        self.accepted
    }
}

#[cfg(test)]
mod tests {
    use super::Positions;

    #[test]
    fn release_waits_for_the_final_position_even_if_the_previous_one_was_accepted() {
        let mut positions = Positions::default();
        positions.queue(10, 20);
        assert_eq!(positions.next_position(), Some(10 << 16 | 20));
        positions.queue(20, 21);
        positions.queue(-1, 22);
        assert_eq!(positions.next_position(), None);
        positions.acknowledge(true);
        assert_eq!(positions.accepted(), None);
        assert_eq!(positions.next_position(), Some(0xffff0016));
        assert_eq!(positions.accepted(), None);
        positions.acknowledge(false);
        assert_eq!(positions.accepted(), Some(false));
        positions.queue(30, 40);
        assert_eq!(positions.accepted(), None);
        assert!(positions.next_position().is_some());
        positions.acknowledge(true);
        assert_eq!(positions.accepted(), Some(true));
    }
}
