package com.uykb.okxsentinel;

import static org.junit.Assert.assertEquals;
import static org.junit.Assert.assertFalse;
import static org.junit.Assert.assertTrue;

import org.junit.Test;

public class SentinelWidgetTest {

    @Test
    public void formatSnapshotRunningPositivePnl() {
        SentinelWidgetProvider.WidgetData data =
                SentinelWidgetProvider.formatSnapshotFields(42.5, 3, true, false, false, false, 2, 9);
        assertEquals("运行", data.statusText);
        assertEquals("+42.50U", data.pnlText);
        assertEquals("3 笔", data.copyText);
        assertEquals("L2/9", data.martinText);
        assertFalse(data.paused);
    }

    @Test
    public void formatSnapshotCircuitBrokenAndPaused() {
        SentinelWidgetProvider.WidgetData data =
                SentinelWidgetProvider.formatSnapshotFields(-12.34, 1, true, true, true, true, 0, 9);
        assertEquals("熔断", data.statusText);
        assertEquals("-12.34U", data.pnlText);
        assertEquals("暂停", data.martinText);
        assertTrue(data.paused);
    }
}
