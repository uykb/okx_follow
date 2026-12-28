package com.uykb.okxsentinel;

import static org.junit.Assert.assertEquals;

import org.junit.Test;

/**
 * JVM unit tests for APK download total size resolution and progress percentage math.
 */
public class ApkDownloadProgressTest {

    @Test
    public void resolveEffectiveTotalBytesPrefersContentLengthThenHeaderThenExpected() {
        assertEquals(1024L, AlertBridgePlugin.resolveEffectiveTotalBytes(1024L, "2048", 4096L));
        assertEquals(2048L, AlertBridgePlugin.resolveEffectiveTotalBytes(-1L, "2048", 4096L));
        assertEquals(2048L, AlertBridgePlugin.resolveEffectiveTotalBytes(0L, " 2048 ", 4096L));
        assertEquals(4096L, AlertBridgePlugin.resolveEffectiveTotalBytes(-1L, "invalid", 4096L));
        assertEquals(4096L, AlertBridgePlugin.resolveEffectiveTotalBytes(0L, "", 4096L));
        assertEquals(4096L, AlertBridgePlugin.resolveEffectiveTotalBytes(0L, null, 4096L));
        assertEquals(0L, AlertBridgePlugin.resolveEffectiveTotalBytes(-1L, "-5", -10L));
    }

    @Test
    public void computeDownloadPercentHandlesUnknownStreamingAndFinishedStates() {
        assertEquals(0, AlertBridgePlugin.computeDownloadPercent(0L, 1000L, false));
        assertEquals(0, AlertBridgePlugin.computeDownloadPercent(500L, 0L, false));
        assertEquals(0, AlertBridgePlugin.computeDownloadPercent(500L, -1L, false));
        assertEquals(25, AlertBridgePlugin.computeDownloadPercent(250L, 1000L, false));
        assertEquals(50, AlertBridgePlugin.computeDownloadPercent(500L, 1000L, false));
        assertEquals(99, AlertBridgePlugin.computeDownloadPercent(1000L, 1000L, false));
        assertEquals(99, AlertBridgePlugin.computeDownloadPercent(1200L, 1000L, false));
        assertEquals(100, AlertBridgePlugin.computeDownloadPercent(500L, 1000L, true));
        assertEquals(100, AlertBridgePlugin.computeDownloadPercent(500L, 0L, true));
    }
}
