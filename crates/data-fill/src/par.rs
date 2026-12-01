//! The fill's parallel steps: on rayon's pool with feature `parallel` (the server and the
//! command line), on the calling thread without it (WebAssembly). Each step's result lands in
//! a `Vec` indexed as its input, never in finish order, so the output does not depend on the
//! thread count or on timing.

/// `f` over `xs` with each index, results in input order.
pub(crate) fn map<T: Sync, R: Send>(xs: &[T], f: impl Fn(usize, &T) -> R + Sync) -> Vec<R> {
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        xs.par_iter().enumerate().map(|(i, x)| f(i, x)).collect()
    }
    #[cfg(not(feature = "parallel"))]
    {
        xs.iter().enumerate().map(|(i, x)| f(i, x)).collect()
    }
}

/// `f` on every element of `xs`, each apart from the others.
pub(crate) fn each_mut<T: Send>(xs: &mut [T], f: impl Fn(&mut T) + Sync) {
    #[cfg(feature = "parallel")]
    {
        use rayon::prelude::*;
        xs.par_iter_mut().for_each(&f);
    }
    #[cfg(not(feature = "parallel"))]
    {
        xs.iter_mut().for_each(f);
    }
}

/// Run every later parallel step of this process on `n` threads (at least 1), the calling
/// thread one of them: with 1, every step runs on the caller and no thread is started. Call
/// it once, before any fill and from the thread that fills: a job child sets the thread count
/// it is charged for this way. Without feature `parallel` there is one thread and nothing to
/// set.
///
/// # Errors
/// When the pool was already built (a second call, or a fill before the first).
pub fn set_threads(n: usize) -> Result<(), String> {
    #[cfg(feature = "parallel")]
    {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n.max(1))
            .use_current_thread()
            .build_global()
            .map_err(|e| format!("fill threads: {e}"))
    }
    #[cfg(not(feature = "parallel"))]
    {
        let _ = n;
        Ok(())
    }
}
