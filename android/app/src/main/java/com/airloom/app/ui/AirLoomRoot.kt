package com.airloom.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.consumeWindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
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
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Rect
import androidx.compose.ui.layout.LayoutCoordinates
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.airloom.app.sync.BluetoothNearby
import com.airloom.app.sync.CoreHolder
import com.airloom.app.ui.components.AirLoomFluidSettingsHost
import com.airloom.app.ui.theme.AirCanvas
import com.airloom.app.ui.theme.AirFaint
import com.airloom.app.ui.theme.AirInk
import com.airloom.app.ui.theme.airCard
import com.airloom.app.util.runCatchingCancellable
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** Single-column shell: home feed with the fluid settings surface over it. */
@Composable
fun AirLoomRoot() {
    val scope = rememberCoroutineScope()
    val snackbar = remember { SnackbarHostState() }
    var showPairing by rememberSaveable { mutableStateOf(false) }
    var settingsOpen by rememberSaveable { mutableStateOf(false) }
    var settingsPageName by rememberSaveable { mutableStateOf(SettingsPage.MAIN.name) }
    var historyTab by rememberSaveable { mutableStateOf("receive") }
    var settingsAnchorBounds by remember { mutableStateOf(Rect.Zero) }
    var settingsAnchorCoords by remember { mutableStateOf<LayoutCoordinates?>(null) }
    var reconnecting by remember { mutableStateOf(false) }
    var reconnectFailed by remember { mutableStateOf(false) }
    var failClearJob by remember { mutableStateOf<Job?>(null) }

    val status by CoreHolder.status.collectAsState()
    val trustedPeerName by CoreHolder.trustedPeerName.collectAsState()
    val feed by CoreHolder.feed.collectAsState()
    val transfers by CoreHolder.transfers.collectAsState()
    val error by CoreHolder.error.collectAsState()

    LaunchedEffect(Unit) {
        runCatchingCancellable { CoreHolder.ensureClient() }
        CoreHolder.refreshStatus()
    }
    LaunchedEffect(status?.peer?.online) {
        if (status?.peer?.online == true) {
            failClearJob?.cancel()
            reconnectFailed = false
        }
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
                            .airCard(shape = RoundedCornerShape(12.dp), elevation = 10.dp)
                            .padding(horizontal = 14.dp, vertical = 11.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(
                            Modifier
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(AirFaint),
                        )
                        Spacer(Modifier.width(9.dp))
                        Text(
                            data.visuals.message,
                            color = AirInk,
                            fontSize = 12.5.sp,
                            modifier = Modifier.weight(1f),
                        )
                    }
                }
            }
        },
    ) { padding ->
        Box(
            Modifier
                .fillMaxSize()
                .padding(padding)
                .consumeWindowInsets(padding),
        ) {
            val settingsPage = runCatching { SettingsPage.valueOf(settingsPageName) }
                .getOrDefault(SettingsPage.MAIN)
            AirLoomFluidSettingsHost(
                isOpen = settingsOpen,
                onClose = {
                    settingsOpen = false
                    settingsPageName = SettingsPage.MAIN.name
                },
                anchorBoundsInRoot = settingsAnchorBounds,
                anchorCoords = settingsAnchorCoords,
                settingsTitle = when (settingsPage) {
                    SettingsPage.MAIN -> "设置"
                    SettingsPage.HISTORY -> "传输记录"
                    SettingsPage.CLIPBOARD -> "后台剪贴板"
                    SettingsPage.ADVANCED -> "高级设置"
                },
                onBackClick = {
                    if (settingsPage != SettingsPage.MAIN) {
                        settingsPageName = SettingsPage.MAIN.name
                    } else {
                        settingsOpen = false
                    }
                },
                backEnabled = settingsOpen,
                surfaceColor = AirCanvas,
                homeContent = { isSettingsAnimating ->
                    HomeScreen(
                        status = status,
                        trustedPeerName = trustedPeerName,
                        feed = feed,
                        transfers = transfers,
                        contentPadding = PaddingValues(0.dp),
                        onOpenSettings = {
                            settingsPageName = SettingsPage.MAIN.name
                            settingsOpen = true
                        },
                        onOpenHistory = { direction ->
                            historyTab = if (direction == "send") "send" else "receive"
                            settingsPageName = SettingsPage.HISTORY.name
                            settingsOpen = true
                        },
                        onSettingsBounds = { bounds ->
                            // Freeze anchor coordinates whenever the backdrop is scaled
                            // during open or close transitions so the target never drifts.
                            if (!settingsOpen && !isSettingsAnimating) {
                                settingsAnchorBounds = bounds
                            }
                        },
                        onSettingsCoords = { coords ->
                            if (!settingsOpen && !isSettingsAnimating) {
                                settingsAnchorCoords = coords
                            }
                        },
                        settingsButtonHidden = isSettingsAnimating,
                        onPair = { showPairing = true },
                        reconnecting = reconnecting,
                        reconnectFailed = reconnectFailed,
                        onReconnect = {
                            if (!reconnecting) {
                                scope.launch {
                                    failClearJob?.cancel()
                                    reconnectFailed = false
                                    reconnecting = true
                                    try {
                                        val btJob = launch(Dispatchers.IO) {
                                            BluetoothNearby.reconnectNow()
                                        }
                                        val irohJob = launch(Dispatchers.IO) {
                                            runCatchingCancellable { CoreHolder.manualReconnect() }
                                        }
                                        val connected = withTimeoutOrNull(8_000L) {
                                            if (CoreHolder.status.value?.peer?.online == true || BluetoothNearby.isConnected()) {
                                                // Already online over remote/other channel: allow up to 3s for BT to join, else keep online.
                                                withTimeoutOrNull(3_000L) {
                                                    BluetoothNearby.state.first { it == BluetoothNearby.State.CONNECTED }
                                                }
                                                true
                                            } else {
                                                combine(CoreHolder.status, BluetoothNearby.state) { s, bt ->
                                                    s?.peer?.online == true || bt == BluetoothNearby.State.CONNECTED
                                                }.first { it }
                                            }
                                        } == true || CoreHolder.status.value?.peer?.online == true || BluetoothNearby.isConnected()
                                        btJob.cancel()
                                        irohJob.cancel()
                                        if (!connected) {
                                            reconnectFailed = true
                                            failClearJob = scope.launch {
                                                delay(3_000L)
                                                reconnectFailed = false
                                            }
                                        }
                                    } finally {
                                        reconnecting = false
                                    }
                                }
                            }
                        },
                        onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
                    )
                },
                settingsContent = { _ ->
                    SettingsScreen(
                        status = status,
                        page = settingsPage,
                        onNavigatePage = { settingsPageName = it.name },
                        historyTab = historyTab,
                        onHistoryTabChange = { historyTab = it },
                        onToast = { message -> scope.launch { snackbar.showSnackbar(message) } },
                    )
                },
            )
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
