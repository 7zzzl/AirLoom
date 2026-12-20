package com.airloom.app.sync

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ClipboardEchoGuardTest {
    @Test
    fun selfWriteWindowBlocksImmediateReencodedEchoFromAnyUri() {
        var now = 0L
        val guard = ClipboardEchoGuard(
            suppressWindowMs = 4_000L,
            fingerprintWindowMs = 10_000L,
            clock = { now },
        )
        guard.rememberSelfWrite(hash = "original", uri = "content://media/airloom/1", now = now)

        assertFalse(guard.acceptImage("original", "content://media/airloom/1", now = 100L))
        assertFalse(guard.acceptImage("reencoded", "content://temp/readback", now = 1_500L))
        assertFalse(guard.acceptImage("reencoded", "content://temp/readback", now = 3_999L))
        assertTrue(guard.acceptImage("reencoded", "content://temp/readback", now = 4_000L))
    }

    @Test
    fun selfWriteHashAndUriFingerprintsStillBlockAfterSuppressionWindow() {
        var now = 0L
        val guard = ClipboardEchoGuard(
            suppressWindowMs = 2_000L,
            fingerprintWindowMs = 10_000L,
            clock = { now },
        )
        guard.rememberSelfWrite(hash = "hash-a", uri = "content://media/airloom/a", now = now)

        assertFalse(guard.acceptImage("hash-a", "content://other", now = 5_000L))
        assertFalse(guard.acceptImage("hash-b", "content://media/airloom/a", now = 5_000L))
        assertTrue(guard.acceptImage("hash-c", "content://media/airloom/c", now = 5_000L))
    }

    @Test
    fun duplicateImageWindowExpiresAndAllowsRecopy() {
        var now = 0L
        val guard = ClipboardEchoGuard(
            suppressWindowMs = 1_000L,
            fingerprintWindowMs = 10_000L,
            clock = { now },
        )

        assertTrue(guard.acceptImage("user-hash", "content://media/user/1", now = 0L))
        assertFalse(guard.acceptImage("user-hash", "content://media/user/1", now = 3_000L))
        assertTrue(guard.acceptImage("user-hash", "content://media/user/1", now = 10_000L))
    }
}
