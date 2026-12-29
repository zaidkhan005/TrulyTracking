package com.focusledger.app

import com.focusledger.app.backup.BackupManager
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class CsvBackupTest {
    @Test fun formulaInjectionPrefixesDangerousLeadingCharacters() {
        assertEquals("'=CMD()", BackupManager.escapeField("=CMD()"))
        assertEquals("'+1", BackupManager.escapeField("+1"))
        assertEquals("'-2", BackupManager.escapeField("-2"))
        assertEquals("'@SUM", BackupManager.escapeField("@SUM"))
        assertEquals("normal", BackupManager.escapeField("normal"))
    }

    @Test fun rfc4180QuotesCommasQuotesAndNewlines() {
        assertEquals("\"a,b\"", BackupManager.escapeField("a,b"))
        assertEquals("\"say \"\"hi\"\"\"", BackupManager.escapeField("say \"hi\""))
        assertTrue(BackupManager.escapeField("line1\nline2").startsWith("\""))
        assertEquals("\"\"\"\"", BackupManager.escapeField("\""))
    }

    @Test fun canonicalHeadersAreFourDistinctFiles() {
        assertEquals("interval_id,device_id,start_utc,end_utc,category,app_or_domain,window_title,source", BackupManager.header("intervals"))
        assertEquals("rule_key,type,label,soft_cap_min_per_hr,updated_utc", BackupManager.header("rules"))
        assertTrue(BackupManager.RECEIPT_HEADERS.startsWith("study_date,gross_desk_min"))
    }
}
