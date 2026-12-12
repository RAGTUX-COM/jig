//! `system(3)` semantics for the terminal's interrupt keys.
//!
//! A script run with inherited stdio shares jig's foreground process group,
//! so Ctrl-C (SIGINT) and Ctrl-\ (SIGQUIT) reach both. The script decides
//! what they mean: it may die of the signal, or handle it and carry on, as a
//! REPL does. jig therefore ignores the two signals while such a script runs
//! and reads the outcome from the script's exit status. That also leaves jig
//! alive to clean up after the script.
//!
//! Signal dispositions belong to the whole process, so the ignoring is
//! counted: it starts with the first running script and ends with the last.

#[cfg(unix)]
mod imp {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, MutexGuard};

    struct Saved {
        interrupt: libc::sigaction,
        quit: libc::sigaction,
    }

    // SAFETY: a `sigaction` is plain data describing a disposition; nothing
    // in it is tied to the thread that read it.
    unsafe impl Send for Saved {}

    struct State {
        /// How many scripts are running with the signals ignored.
        holders: usize,
        /// The dispositions to put back when the last one finishes.
        saved: Option<Saved>,
    }

    static STATE: Mutex<State> = Mutex::new(State { holders: 0, saved: None });

    /// Whether a child must put the signal back to its default disposition:
    /// true while jig ignores it only on behalf of a running script. (If it
    /// was ignored before, as for a background job, children keep that.)
    /// Atomics, because the child reads them between `fork` and `exec`.
    static RESET_INTERRUPT: AtomicBool = AtomicBool::new(false);
    static RESET_QUIT: AtomicBool = AtomicBool::new(false);

    fn state() -> MutexGuard<'static, State> {
        STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Install `action` for `signal` (or only look, with `None`) and return
    /// the disposition that was in effect.
    fn exchange(signal: libc::c_int, action: Option<&libc::sigaction>) -> libc::sigaction {
        // SAFETY: both pointers are null or point at valid `sigaction`s, and
        // the signal numbers passed here are valid.
        unsafe {
            let mut previous: libc::sigaction = std::mem::zeroed();
            let action = action.map_or(std::ptr::null(), |a| a as *const libc::sigaction);
            libc::sigaction(signal, action, &mut previous);
            previous
        }
    }

    fn ignore() -> libc::sigaction {
        // SAFETY: an all-zero `sigaction` is valid, and `sigemptyset` only
        // writes to the mask it is given.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = libc::SIG_IGN;
            libc::sigemptyset(&mut action.sa_mask);
            action
        }
    }

    /// While one of these exists, the process ignores SIGINT and SIGQUIT.
    /// Dropping the last one restores the previous dispositions.
    pub(crate) struct IgnoreInterrupts(());

    impl IgnoreInterrupts {
        pub(crate) fn begin() -> IgnoreInterrupts {
            let mut state = state();
            if state.holders == 0 {
                let saved = Saved { interrupt: exchange(libc::SIGINT, None), quit: exchange(libc::SIGQUIT, None) };
                // The flags go up before the signals are ignored and come
                // down after they are restored, so a child forked by another
                // thread at any moment never keeps an ignore that is ours.
                RESET_INTERRUPT.store(saved.interrupt.sa_sigaction != libc::SIG_IGN, Ordering::SeqCst);
                RESET_QUIT.store(saved.quit.sa_sigaction != libc::SIG_IGN, Ordering::SeqCst);
                let ignore = ignore();
                exchange(libc::SIGINT, Some(&ignore));
                exchange(libc::SIGQUIT, Some(&ignore));
                state.saved = Some(saved);
            }
            state.holders += 1;
            IgnoreInterrupts(())
        }
    }

    impl Drop for IgnoreInterrupts {
        fn drop(&mut self) {
            let mut state = state();
            state.holders -= 1;
            if state.holders == 0
                && let Some(saved) = state.saved.take()
            {
                exchange(libc::SIGINT, Some(&saved.interrupt));
                exchange(libc::SIGQUIT, Some(&saved.quit));
                RESET_INTERRUPT.store(false, Ordering::SeqCst);
                RESET_QUIT.store(false, Ordering::SeqCst);
            }
        }
    }

    /// Make the child start with the default dispositions for the signals
    /// jig is ignoring: an ignored signal would otherwise stay ignored
    /// across `exec`, and the script could not be interrupted at all.
    ///
    /// `always` is for a child spawned under an [`IgnoreInterrupts`]. Other
    /// children only need this when a script happens to be running on
    /// another thread, and are otherwise spawned untouched.
    pub(crate) fn default_in_child(command: &mut Command, always: bool) {
        if !always && !RESET_INTERRUPT.load(Ordering::SeqCst) && !RESET_QUIT.load(Ordering::SeqCst) {
            return;
        }
        // SAFETY: the closure runs in the forked child before `exec` and
        // only loads atomics and calls `signal`, which are async-signal-safe.
        unsafe {
            command.pre_exec(|| {
                if RESET_INTERRUPT.load(Ordering::SeqCst) {
                    libc::signal(libc::SIGINT, libc::SIG_DFL);
                }
                if RESET_QUIT.load(Ordering::SeqCst) {
                    libc::signal(libc::SIGQUIT, libc::SIG_DFL);
                }
                Ok(())
            });
        }
    }
}

#[cfg(unix)]
mod terminate {
    use std::sync::Mutex;

    /// Send SIGTERM to a child that shares jig's process group, and to what
    /// the child has started.
    ///
    /// When jig leads the group, the group is jig's own job (jig and its
    /// descendants, plus whatever a shell put in a pipeline with it), and
    /// the whole of it is signalled. jig ignores the signal for that
    /// moment, so that it survives to report the outcome and clean up, and
    /// then restores its previous disposition. When jig is merely a member
    /// of a group that something else leads (a build tool that started it,
    /// say), the group is not jig's to stop, and only the child is
    /// signalled. The same goes for a child that has moved to another group.
    pub(crate) fn terminate_in_shared_group(child: libc::pid_t) {
        // One at a time: an overlapping call would save "ignored" as the
        // disposition to restore.
        static SENDING: Mutex<()> = Mutex::new(());
        let _sending = SENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // SAFETY: plain syscalls with valid arguments. The child has not
        // been waited for, so its id is still its own.
        unsafe {
            let group = libc::getpgrp();
            if group != libc::getpid() || libc::getpgid(child) != group {
                libc::kill(child, libc::SIGTERM);
                return;
            }
            let mut ignore: libc::sigaction = std::mem::zeroed();
            ignore.sa_sigaction = libc::SIG_IGN;
            libc::sigemptyset(&mut ignore.sa_mask);
            let mut previous: libc::sigaction = std::mem::zeroed();
            libc::sigaction(libc::SIGTERM, &ignore, &mut previous);
            // A signal that is ignored when it is generated is discarded
            // there and then, so none is left pending for jig afterwards.
            libc::kill(0, libc::SIGTERM);
            libc::sigaction(libc::SIGTERM, &previous, std::ptr::null_mut());
        }
    }
}

#[cfg(unix)]
pub(crate) use terminate::terminate_in_shared_group;

#[cfg(not(unix))]
mod imp {
    use std::process::Command;

    pub(crate) struct IgnoreInterrupts(());

    impl IgnoreInterrupts {
        pub(crate) fn begin() -> IgnoreInterrupts {
            IgnoreInterrupts(())
        }
    }

    pub(crate) fn default_in_child(_command: &mut Command, _always: bool) {}
}

pub(crate) use imp::{IgnoreInterrupts, default_in_child};
