package com.uykb.okxsentinel;

import static org.junit.Assert.assertEquals;

import org.junit.Test;

/**
 * JVM unit tests for {@link AlertForegroundService#resolveAlertRoute(String, String)}.
 */
public class AlertRouteParserTest {

    @Test
    public void explicitValidRouteOverridesCategory() {
        assertEquals("/positions?instId=BTC-USDT-SWAP",
                AlertForegroundService.resolveAlertRoute("/positions?instId=BTC-USDT-SWAP", "martin"));
        assertEquals("/alerts/123",
                AlertForegroundService.resolveAlertRoute("  /alerts/123  ", "risk"));
    }

    @Test
    public void unsafeOrInvalidExplicitRouteFallsBackToCategory() {
        assertEquals("/martin",
                AlertForegroundService.resolveAlertRoute("//evil.example/path", "martin"));
        assertEquals("/copytrade",
                AlertForegroundService.resolveAlertRoute("https://evil.example", "risk"));
        assertEquals("/positions",
                AlertForegroundService.resolveAlertRoute("javascript:alert(1)", "signal"));
        assertEquals("/alerts",
                AlertForegroundService.resolveAlertRoute("relative/path", ""));
        assertEquals("/alerts",
                AlertForegroundService.resolveAlertRoute("   ", null));
        assertEquals("/martin",
                AlertForegroundService.resolveAlertRoute(null, "martin"));
    }

    @Test
    public void categoryMappingsAreCaseInsensitiveAndTrimmed() {
        assertEquals("/martin", AlertForegroundService.resolveAlertRoute("", "martin"));
        assertEquals("/martin", AlertForegroundService.resolveAlertRoute("", "  MARTIN "));
        assertEquals("/copytrade", AlertForegroundService.resolveAlertRoute("", "copytrade"));
        assertEquals("/copytrade", AlertForegroundService.resolveAlertRoute("", "CopyTrade"));
        assertEquals("/copytrade", AlertForegroundService.resolveAlertRoute("", "risk"));
        assertEquals("/copytrade", AlertForegroundService.resolveAlertRoute("", " RISK "));
        assertEquals("/positions", AlertForegroundService.resolveAlertRoute("", "signal"));
        assertEquals("/positions", AlertForegroundService.resolveAlertRoute("", "SIGNAL"));
    }

    @Test
    public void unknownOrMissingCategoryDefaultsToAlerts() {
        assertEquals("/alerts", AlertForegroundService.resolveAlertRoute("", "unknown"));
        assertEquals("/alerts", AlertForegroundService.resolveAlertRoute("", ""));
        assertEquals("/alerts", AlertForegroundService.resolveAlertRoute(null, null));
    }
}
