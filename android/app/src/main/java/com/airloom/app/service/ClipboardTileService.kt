package com.airloom.app.service

import android.app.PendingIntent
import android.content.Intent
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import com.airloom.app.R
import com.airloom.app.data.ClipboardTileState

/** Quick Settings tile: explicitly sends the current clipboard text to the PC. */
class ClipboardTileService : TileService() {
    override fun onTileAdded() {
        super.onTileAdded()
        // One of the three independent signals: the system added the tile.
        ClipboardTileState.setAdded(applicationContext, true)
    }

    override fun onTileRemoved() {
        super.onTileRemoved()
        // Removal is authoritative, even if an add request was still pending.
        ClipboardTileState.setAdded(applicationContext, false)
    }

    override fun onStartListening() {
        super.onStartListening()
        // Self-heal when the user added the tile through the system editor or
        // an earlier callback was lost. Listening implies the tile exists.
        ClipboardTileState.setAdded(applicationContext, true)
        updateTile()
    }

    override fun onClick() {
        super.onClick()
        val intent = Intent(this, ClipboardTileActivity::class.java).apply {
            addFlags(
                Intent.FLAG_ACTIVITY_NEW_TASK or
                    Intent.FLAG_ACTIVITY_CLEAR_TOP or
                    Intent.FLAG_ACTIVITY_SINGLE_TOP,
            )
        }
        if (Build.VERSION.SDK_INT >= 34) {
            val pendingIntent = PendingIntent.getActivity(
                this,
                0,
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            startActivityAndCollapse(pendingIntent)
        } else {
            @Suppress("DEPRECATION")
            startActivityAndCollapse(intent)
        }
    }

    private fun updateTile() {
        val tile: Tile = qsTile ?: return
        tile.label = getString(R.string.clipboard_tile_label)
        tile.state = Tile.STATE_INACTIVE
        tile.updateTile()
    }
}
