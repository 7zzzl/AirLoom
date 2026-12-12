package com.airloom.app.ui

import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import com.airloom.app.sync.CoreHolder
import kotlinx.coroutines.launch

/** Single-column shell: home feed or the settings page, never a tab bar or drawer. */
@Composable
fun AirLoomRoot() {
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    var showSettings by rememberSaveable { mutableStateOf(false) }
    var showPairing by rememberSaveable { mutableStateOf(false) }
    var pairingRefresh by remember { mutableStateOf(0) }

    val status by CoreHolder.status.collectAsState()
    val feed by CoreHolder.feed.collectAsState()
    val transfers by CoreHolder.transfers.collectAsState()
    val error by CoreHolder.error.collectAsState()

    LaunchedEffect(Unit) {
        runCatching { CoreHolder.ensureClient() }
        CoreHolder.refreshStatus()
    }
    LaunchedEffect(error) {
        error?.let { snackbar.showSnackbar(it) }
    }

    Scaffold(snackbarHost = { SnackbarHost(snackbar) }) { padding ->
        Surface(
            modifier = Modifier
                .fillMaxSize()
                .then(Modifier),
            color = MaterialTheme.colorScheme.background,
        ) {
            if (showSettings) {
                SettingsScreen(
                    status = status,
                    contentPadding = padding,
                    onBack = { showSettings = false },
                    onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
                )
            } else {
                HomeScreen(
                    status = status,
                    feed = feed,
                    transfers = transfers,
                    contentPadding = padding,
                    onOpenSettings = { showSettings = true },
                    onPair = {
                        showPairing = true
                        pairingRefresh++
                        scope.launch { runCatching { CoreHolder.refreshPairing() } }
                    },
                    onReconnect = { scope.launch { runCatching { CoreHolder.reconnect() } } },
                    onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
                )
            }
        }
    }

    if (showPairing) {
        PairingDialog(
            onDismiss = { showPairing = false },
            onPaired = {
                showPairing = false
                scope.launch { snackbar.showSnackbar("配对成功") }
            },
            onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
        )
    }
}
