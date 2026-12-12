package com.airloom.app.util

import kotlinx.coroutines.CancellationException

/**
 * Like [runCatching], but never turns coroutine cancellation into a failure.
 *
 * Compose cancels `rememberCoroutineScope`/`LaunchedEffect` jobs when a screen
 * leaves the composition. Those cancellations are control flow, not errors:
 * swallowing them made the UI surface "The coroutine scope left the composition"
 * in a Snackbar. Rethrowing lets the coroutine finish cancellation normally.
 */
inline fun <T> runCatchingCancellable(block: () -> T): Result<T> =
    try {
        Result.success(block())
    } catch (cancelled: CancellationException) {
        throw cancelled
    } catch (failure: Throwable) {
        Result.failure(failure)
    }
