package com.airloom.app.data

import android.content.Context
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * Persisted "is the Quick Settings clipboard tile present" state.
 *
 * The native add-tile request callback, TileService lifecycle callbacks and
 * onStartListening all funnel through here, so the settings row can react
 * without waiting for a new system window or a settings refresh.
 */
object ClipboardTileState {
    private val _added = MutableStateFlow(false)
    val added: StateFlow<Boolean> = _added.asStateFlow()

    @Volatile
    private var initialized = false

    /** Read the persisted value into the live flow. Safe to call from onResume. */
    fun refresh(context: Context) {
        _added.value = AppSettings.get(context).clipboardTileAdded
        initialized = true
    }

    fun setAdded(context: Context, added: Boolean) {
        AppSettings.get(context).clipboardTileAdded = added
        _added.value = added
        initialized = true
    }

    fun isInitialized(): Boolean = initialized
}
