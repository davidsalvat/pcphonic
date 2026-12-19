package app.pcphonic

import android.content.Context
import android.util.Log
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import uniffi.pcphonic_mobile.TrustedPc

/**
 * One computer this phone paired with (spec §3.4). No secrets: the fingerprint is public, and the
 * name and addresses never leave the phone (never logged either).
 */
data class SavedComputer(
    /** SHA-256 of the computer's certificate, lowercase hex (64 characters). */
    val fp: String,
    val pcId: String,
    val name: String,
    val port: Int,
    /** Last known addresses, at most [Computers.MAX_ADDRS]. */
    val addrs: List<String>,
    /** The computer's connection majors, when known. */
    val majors: List<Int>,
    /** When it was last paired or used (milliseconds, wall clock). */
    val lastUsed: Long,
    /** The computer said it no longer recognises this phone: it needs a new scan. */
    val forgotten: Boolean,
) {
    fun toTrustedPc() = TrustedPc(
        fp = hexToBytes(fp) ?: ByteArray(0),
        pcId = pcId,
        name = name,
        port = port.toUShort(),
        addrs = addrs,
        majors = ByteArray(majors.size) { majors[it].toByte() },
    )
}

/**
 * The saved computers, as an immutable value: every change returns a new list. Pure (no Android
 * I/O), so the JVM tests cover it; [ComputerStore] persists it.
 */
data class Computers(val items: List<SavedComputer> = emptyList()) {

    fun find(fp: ByteArray): SavedComputer? = find(bytesToHex(fp))

    private fun find(fp: String): SavedComputer? = items.firstOrNull { it.fp == fp }

    fun mostRecent(): SavedComputer? = items.maxByOrNull { it.lastUsed }

    /** A new pairing: the same fingerprint replaces its record; a ninth drops the least recently used. */
    fun upsert(pc: TrustedPc, now: Long): Computers {
        val entry = SavedComputer(
            fp = bytesToHex(pc.fp),
            pcId = pc.pcId,
            name = pc.name,
            port = pc.port.toInt(),
            addrs = pc.addrs.take(MAX_ADDRS),
            majors = pc.majors.map { it.toInt() and 0xff },
            lastUsed = now,
            forgotten = false,
        )
        val others = items.filter { it.fp != entry.fp }.sortedByDescending { it.lastUsed }.take(MAX_ITEMS - 1)
        return Computers(others + entry)
    }

    fun markForgotten(fp: ByteArray) = change(bytesToHex(fp)) { it.copy(forgotten = true) }

    fun updateAddresses(fp: ByteArray, port: Int, addrs: List<String>) =
        change(bytesToHex(fp)) { it.copy(port = port, addrs = addrs.take(MAX_ADDRS)) }

    fun remove(fp: ByteArray) = Computers(items.filter { it.fp != bytesToHex(fp) })

    private fun change(fp: String, f: (SavedComputer) -> SavedComputer) =
        if (find(fp) == null) this else Computers(items.map { if (it.fp == fp) f(it) else it })

    fun toJson(): String = JSONArray().apply {
        for (c in items) {
            put(
                JSONObject()
                    .put("fp", c.fp)
                    .put("pc_id", c.pcId)
                    .put("name", c.name)
                    .put("port", c.port)
                    .put("addrs", JSONArray(c.addrs))
                    .put("majors", JSONArray(c.majors))
                    .put("last_used", c.lastUsed)
                    .put("forgotten", c.forgotten),
            )
        }
    }.toString()

    companion object {
        const val MAX_ITEMS = 8
        const val MAX_ADDRS = 4

        /** Reads [toJson]'s output. Unreadable entries are skipped; an unreadable file reads as empty. */
        fun fromJson(text: String): Computers {
            val array = try {
                JSONArray(text)
            } catch (e: org.json.JSONException) {
                return Computers()
            }
            val items = (0 until array.length()).mapNotNull { i ->
                try {
                    val o = array.getJSONObject(i)
                    val fp = o.getString("fp")
                    if (hexToBytes(fp)?.size != FP_LEN) return@mapNotNull null
                    SavedComputer(
                        fp = fp,
                        pcId = o.getString("pc_id"),
                        name = o.getString("name"),
                        port = o.getInt("port"),
                        addrs = o.getJSONArray("addrs").let { a -> (0 until a.length()).map { a.getString(it) } }
                            .take(MAX_ADDRS),
                        majors = o.optJSONArray("majors")?.let { a -> (0 until a.length()).map { a.getInt(it) } }
                            ?: emptyList(),
                        lastUsed = o.getLong("last_used"),
                        forgotten = o.optBoolean("forgotten", false),
                    )
                } catch (e: org.json.JSONException) {
                    null
                }
            }
            return Computers(items.take(MAX_ITEMS))
        }

        private const val FP_LEN = 32
    }
}

/**
 * The saved computers on disk: `filesDir/computers.json` (app-private, excluded from backup and
 * device transfer). Cached in memory; writes are atomic (temp file + rename). Thread-safe: the
 * screen and the service both use it.
 */
object ComputerStore {
    private const val TAG = "pcphonic"
    private const val FILE = "computers.json"

    private var cache: Computers? = null

    @Synchronized
    fun load(ctx: Context): Computers = cache ?: read(ctx).also { cache = it }

    fun mostRecent(ctx: Context): SavedComputer? = load(ctx).mostRecent()

    fun upsert(ctx: Context, pc: TrustedPc) = update(ctx) { it.upsert(pc, System.currentTimeMillis()) }

    fun markForgotten(ctx: Context, fp: ByteArray) = update(ctx) { it.markForgotten(fp) }

    fun updateAddresses(ctx: Context, fp: ByteArray, port: Int, addrs: List<String>) =
        update(ctx) { it.updateAddresses(fp, port, addrs) }

    fun remove(ctx: Context, fp: ByteArray) = update(ctx) { it.remove(fp) }

    @Synchronized
    private fun update(ctx: Context, f: (Computers) -> Computers) {
        val before = load(ctx)
        val after = f(before)
        if (after == before) return
        cache = after
        write(ctx, after)
    }

    private fun read(ctx: Context): Computers {
        val file = File(ctx.filesDir, FILE)
        if (!file.exists()) return Computers()
        return try {
            Computers.fromJson(file.readText())
        } catch (e: java.io.IOException) {
            Log.w(TAG, "saved computers unreadable: ${e.javaClass.simpleName}")
            Computers()
        }
    }

    private fun write(ctx: Context, computers: Computers) {
        val file = File(ctx.filesDir, FILE)
        val tmp = File(ctx.filesDir, "$FILE.tmp")
        try {
            tmp.writeText(computers.toJson())
            if (!tmp.renameTo(file)) {
                // Some file systems do not replace on rename.
                file.delete()
                if (!tmp.renameTo(file)) Log.w(TAG, "saved computers not written")
            }
        } catch (e: java.io.IOException) {
            Log.w(TAG, "saved computers not written: ${e.javaClass.simpleName}")
        }
    }
}

private val HEX = "0123456789abcdef".toCharArray()

fun bytesToHex(bytes: ByteArray): String {
    val out = CharArray(bytes.size * 2)
    bytes.forEachIndexed { i, b ->
        out[2 * i] = HEX[(b.toInt() shr 4) and 0xf]
        out[2 * i + 1] = HEX[b.toInt() and 0xf]
    }
    return String(out)
}

fun hexToBytes(hex: String): ByteArray? {
    if (hex.length % 2 != 0) return null
    val out = ByteArray(hex.length / 2)
    for (i in out.indices) {
        val hi = Character.digit(hex[2 * i], 16)
        val lo = Character.digit(hex[2 * i + 1], 16)
        if (hi < 0 || lo < 0) return null
        out[i] = ((hi shl 4) or lo).toByte()
    }
    return out
}

/**
 * Computers the user removed whose removal has not reached the store yet (it is written off the
 * main thread). A read of the store that lands first would bring the row back for a moment; each
 * one stays hidden until a read no longer has it. Main thread only.
 */
class Removals {
    private val pending = mutableSetOf<String>()

    /** [fp]: lowercase hex, as [SavedComputer.fp]. */
    fun add(fp: String) {
        pending += fp
    }

    /** [stored] without the computers being removed; those already gone from it are released. */
    fun hide(stored: Computers): Computers {
        if (pending.isEmpty()) return stored
        pending.retainAll(stored.items.map { it.fp }.toSet())
        return Computers(stored.items.filter { it.fp !in pending })
    }

    fun isEmpty(): Boolean = pending.isEmpty()
}
