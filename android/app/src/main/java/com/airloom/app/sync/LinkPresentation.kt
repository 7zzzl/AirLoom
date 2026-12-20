package com.airloom.app.sync

import uniffi.airloom_core.FfiStatus
import uniffi.airloom_core.FfiTransfer

/**
 * One immutable snapshot for every home-screen element that describes the link.
 *
 * These flows are refreshed by different core callbacks. Reading them directly
 * from separate composables made it possible for the status capsule and the
 * transfer card to render two different moments in time. CoreHolder publishes
 * this snapshot from one combined flow, and all link wording is derived here.
 */
data class UiState(
    val status: FfiStatus? = null,
    val transfers: List<FfiTransfer> = emptyList(),
    val wfdWaiting: Boolean = false,
    val relayTransferActive: Boolean = false,
    val link: LinkPresentation = resolveLinkPresentation(status, wfdWaiting, relayTransferActive),
)

enum class LinkRoute {
    OFFLINE,
    WIFI_DIRECT,
    LAN,
    BLUETOOTH,
    REMOTE_P2P,
    RELAY,
    UNKNOWN,
}

data class LinkPresentation(
    val route: LinkRoute,
    /** Compact badge next to the peer name in the top capsule. */
    val topBadge: String,
    /** The same actual route, named for the transfer card. */
    val channelLabel: String,
    /** Derived only from the actual selected route; never guessed from file size. */
    val relayFallback: Boolean,
) {
    val isNearField: Boolean get() = route == LinkRoute.WIFI_DIRECT
}

/**
 * Pure mapping from the core's selected route to all link-facing text.
 * Deliberately does not inspect transfer size, zero-byte progress or pending
 * WFD warm-up: those are intents, not proof of the route currently in use.
 */
fun resolveLinkPresentation(
    status: FfiStatus?,
    @Suppress("UNUSED_PARAMETER") wfdWaiting: Boolean = false,
    @Suppress("UNUSED_PARAMETER") relayTransferActive: Boolean = false,
): LinkPresentation {
    val peer = status?.peer
    if (peer == null || !peer.online) {
        return LinkPresentation(
            route = LinkRoute.OFFLINE,
            topBadge = "",
            channelLabel = status?.channelLabel?.trim()?.takeIf { it.isNotEmpty() } ?: "远程通道",
            relayFallback = false,
        )
    }
    // peer and status come from the same Rust snapshot. Apply the fixed display
    // priority defensively so a stale remote label can never hide an active
    // near-field route: WFD > LAN > Bluetooth > remote.
    val channel = peer.channel.trim().ifEmpty { status.channel.trim() }
    val route = when {
        status.wifiDirectActive || channel == "wifi_direct" -> LinkRoute.WIFI_DIRECT
        status.localLanOnline || channel == "lan" || channel == "local_lan" -> LinkRoute.LAN
        status.bleConnected || channel == "bluetooth" -> LinkRoute.BLUETOOTH
        channel == "relay" -> LinkRoute.RELAY
        channel == "remote_p2p" -> LinkRoute.REMOTE_P2P
        else -> LinkRoute.UNKNOWN
    }
    val rawLabel = status.channelLabel.trim().ifEmpty { peer.channelLabel.trim() }
    return when (route) {
        LinkRoute.WIFI_DIRECT -> LinkPresentation(route, "近场直连", "近场直连", false)
        LinkRoute.LAN -> LinkPresentation(route, "局域网", "局域网", false)
        LinkRoute.BLUETOOTH -> LinkPresentation(route, "蓝牙", "蓝牙", false)
        LinkRoute.REMOTE_P2P -> LinkPresentation(route, "远程 P2P", "远程 P2P", false)
        LinkRoute.RELAY -> LinkPresentation(route, "远程中继", "远程中继", true)
        LinkRoute.UNKNOWN -> LinkPresentation(route, rawLabel, rawLabel.ifEmpty { "远程通道" }, false)
        LinkRoute.OFFLINE -> error("handled above")
    }
}
