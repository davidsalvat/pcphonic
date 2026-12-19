package app.pcphonic

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.pcphonic_mobile.TrustedPc

class ComputerStoreTest {

    private fun pc(n: Int, name: String = "PC $n", addrs: List<String> = listOf("192.168.1.$n")) = TrustedPc(
        fp = ByteArray(32) { n.toByte() },
        pcId = "pcid$n",
        name = name,
        port = (47000 + n).toUShort(),
        addrs = addrs,
        majors = byteArrayOf(2),
    )

    @Test
    fun round_trip_json() {
        val list = Computers()
            .upsert(pc(1), now = 10)
            .upsert(pc(2), now = 20)
            .markForgotten(pc(2).fp)
        val back = Computers.fromJson(list.toJson())
        assertEquals(list, back)
        val second = back.find(pc(2).fp)!!
        assertTrue(second.forgotten)
        assertEquals("PC 2", second.name)
        assertEquals(47002, second.port)
        assertEquals(listOf("192.168.1.2"), second.addrs)
        assertTrue(second.toTrustedPc().fp.contentEquals(pc(2).fp))
        assertTrue(second.toTrustedPc().majors.contentEquals(byteArrayOf(2)))
    }

    @Test
    fun damaged_json_reads_as_empty() {
        assertTrue(Computers.fromJson("not json").items.isEmpty())
        assertTrue(Computers.fromJson("""[{"fp":"zz"}]""").items.isEmpty())
    }

    @Test
    fun same_fp_replaces() {
        val list = Computers()
            .upsert(pc(1), now = 10)
            .markForgotten(pc(1).fp)
            .upsert(pc(1, name = "Renamed"), now = 30)
        assertEquals(1, list.items.size)
        val only = list.mostRecent()!!
        assertEquals("Renamed", only.name)
        assertEquals(30L, only.lastUsed)
        // A rescan of a computer that forgot this phone makes it usable again.
        assertFalse(only.forgotten)
    }

    @Test
    fun ninth_drops_least_recently_used() {
        var list = Computers()
        // Inserted out of order: pc(5) is the least recently used one.
        for (n in 1..8) list = list.upsert(pc(n), now = if (n == 5) 1L else 100L + n)
        list = list.upsert(pc(9), now = 500)
        assertEquals(8, list.items.size)
        assertNull(list.find(pc(5).fp))
        assertEquals("PC 9", list.mostRecent()!!.name)
    }

    @Test
    fun addresses_capped_at_4() {
        val many = (1..6).map { "10.0.0.$it" }
        val list = Computers().upsert(pc(1, addrs = many), now = 1)
        assertEquals(many.take(4), list.mostRecent()!!.addrs)
        val updated = list.updateAddresses(pc(1).fp, port = 5000, addrs = many.reversed())
        assertEquals(many.reversed().take(4), updated.mostRecent()!!.addrs)
        assertEquals(5000, updated.mostRecent()!!.port)
    }

    @Test
    fun remove_and_unknown_fp() {
        val list = Computers().upsert(pc(1), now = 1)
        assertEquals(list, list.updateAddresses(pc(2).fp, port = 1, addrs = listOf("10.0.0.1")))
        assertNull(list.remove(pc(1).fp).mostRecent())
    }

    /** The removed row stays gone even when a read of the store lands before the removal does. */
    @Test
    fun a_removed_computer_does_not_come_back_from_a_stale_read() {
        val both = Computers().upsert(pc(1), now = 10).upsert(pc(2), now = 20)
        val removing = Removals()
        removing.add(both.find(pc(1).fp)!!.fp)
        // Two polls read the store before the removal reached it.
        repeat(2) { assertEquals(listOf("PC 2"), removing.hide(both).items.map { it.name }) }
        assertFalse(removing.isEmpty())
        // The store confirms: the hold is released.
        val after = both.remove(pc(1).fp)
        assertEquals(after, removing.hide(after))
        assertTrue(removing.isEmpty())
        // Paired again later: it shows.
        val again = after.upsert(pc(1), now = 30)
        assertEquals(again, removing.hide(again))
    }
}
