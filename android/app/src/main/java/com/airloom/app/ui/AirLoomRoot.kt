package com.airloom.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.airloom.app.sync.CoreHolder
import com.airloom.app.ui.theme.AirCanvas
import com.airloom.app.ui.theme.AirCard
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.airCard
import com.airloom.app.util.runCatchingCancellable
import kotlinx.coroutines.launch

/** Single-column shell: home feed or the settings page, never a tab bar or drawer. */
@Composable
fun AirLoomRoot() {
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    var showSettings by rememberSaveable { mutableStateOf(false) }
    var showPairing by rememberSaveable { mutableStateOf(false) }

    val status by CoreHolder.status.collectAsState()
    val feed by CoreHolder.feed.collectAsState()
    val transfers by CoreHolder.transfers.collectAsState()
    val error by CoreHolder.error.collectAsState()

    LaunchedEffect(Unit) {
        runCatchingCancellable { CoreHolder.ensureClient() }
        CoreHolder.refreshStatus()
    }
    LaunchedEffect(error) {
        error?.let { snackbar.showSnackbar(it) }
    }

    Scaffold(
        containerColor = AirCanvas,
        snackbarHost = {
            SnackbarHost(snackbar) { data ->
                Box(Modifier.padding(horizontal = 16.dp, vertical = 20.dp)) {
                    Row(
                        Modifier
                            .fillMaxWidth()
                            .airCard(shape = RoundedCornerShape(14.dp), elevation = 10.dp)
                            .padding(horizontal = 16.dp, vertical = 13.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Text(
                            data.visuals.message,
                            color = AirInk,
                            fontSize = 13.sp,
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                }
            }
        },
    ) { padding ->
        Box(
            Modifier
                .fillMaxSize()
                .padding(padding),
        ) {
            if (showSettings) {
                SettingsScreen(
                    status = status,
                    contentPadding = androidx.compose.foundation.layout.PaddingValues(0.dp),
                    onBack = { showSettings = false },
                    onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
                )
            } else {
                HomeScreen(
                    status = status,
                    feed = feed,
                    transfers = transfers,
                    contentPadding = androidx.compose.foundation.layout.PaddingValues(0.dp),
                    onOpenSettings = { showSettings = true },
                    onPair = {
                        showPairing = true
                        scope.launch { runCatchingCancellable { CoreHolder.refreshPairing() } }
                    },
                    onReconnect = {
                        scope.launch {
                            val ok = runCatchingCancellable { CoreHolder.reconnect() }.getOrNull()
                            if (ok != true) {
                                snackbar.showSnackbar("旧连接不可用，请重新扫码配对")
                                showPairing = true
                                runCatchingCancellable { CoreHolder.refreshPairing() }
                            }
                        }
                    },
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
