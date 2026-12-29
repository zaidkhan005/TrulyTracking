package com.focusledger.app

import com.focusledger.app.data.NsdDiscovery
import org.junit.Assert.assertEquals
import org.junit.Test

class NsdDiscoveryTest {
    @Test fun mergeKeepsQrBasesFirstAndRemovesDuplicates() {
        val merged = NsdDiscovery.mergeBases(
            listOf("http://desk.local:4321/", "http://100.64.0.5:4321"),
            listOf("http://192.168.1.20:4321", "http://desk.local:4321", " "),
        )
        assertEquals(
            listOf("http://desk.local:4321", "http://100.64.0.5:4321", "http://192.168.1.20:4321"),
            merged,
        )
    }

    @Test fun mergeHandlesEmptyLists() {
        assertEquals(emptyList<String>(), NsdDiscovery.mergeBases(emptyList(), emptyList()))
        assertEquals(listOf("http://a:1"), NsdDiscovery.mergeBases(emptyList(), listOf("http://a:1")))
    }

    @Test fun serviceTypeMatchesDesktopAdvertisement() {
        assertEquals("_focusledger._tcp.", NsdDiscovery.SERVICE_TYPE)
    }
}
