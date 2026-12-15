package ru.miro.fiscal

import android.content.Context
import android.database.sqlite.SQLiteDatabase
import android.database.sqlite.SQLiteOpenHelper

private inline fun <T> SQLiteDatabase.atomic(action: () -> T): T {
    beginTransaction()
    try { return action().also { setTransactionSuccessful() } }
    finally { endTransaction() }
}

private fun SQLiteDatabase.number(sql: String) = compileStatement(sql).use { it.simpleQueryForLong() }

private class Store(ctx: Context, name: String, val schema: List<String>) :
    SQLiteOpenHelper(ctx, name, null, 1) {
    override fun onConfigure(db: SQLiteDatabase) { db.execSQL("PRAGMA synchronous=FULL") }
    override fun onCreate(db: SQLiteDatabase) { schema.forEach { db.execSQL(it) } }
    override fun onUpgrade(db: SQLiteDatabase, oldVersion: Int, newVersion: Int) =
        error("Миграция не определена")
}

// Intentionally NO deduplication in the device. A second call would create another FD.
class FakeFn(ctx: Context, prefix: String) : AutoCloseable {
    private val store = Store(ctx, "$prefix.fn", listOf(
        "CREATE TABLE archive(fd INTEGER PRIMARY KEY AUTOINCREMENT, payload TEXT NOT NULL)"
    ))
    private val db get() = store.writableDatabase
    fun last() = db.number("SELECT coalesce(max(fd),0) FROM archive")
    fun count() = db.number("SELECT count(*) FROM archive")
    fun issue(body: String) = db.execSQL("INSERT INTO archive(payload) VALUES (?)", arrayOf(body))
    fun find(body: String): Long? = db.rawQuery(
        "SELECT fd FROM archive WHERE payload=? LIMIT 2", arrayOf(body)
    ).use { if (it.count == 1 && it.moveToFirst()) it.getLong(0) else null }
    override fun close() = store.close()
}

enum class Point { RESERVED, ARMED, ISSUED, STORED, RECEIVED }
enum class Outcome { IDLE, DONE, REVIEW }
data class Proof(val event: String, val fd: Long)
data class Stats(val queued: Long, val uncertain: Long, val proven: Long, val waiting: Long)

class Terminal(ctx: Context, prefix: String, val fn: FakeFn) : AutoCloseable {
    private val store = Store(ctx, "$prefix.queue", listOf(
        """CREATE TABLE jobs(seq INTEGER PRIMARY KEY AUTOINCREMENT, event TEXT UNIQUE NOT NULL,
            orderId TEXT NOT NULL, payload TEXT NOT NULL, armed INTEGER NOT NULL DEFAULT 0,
            fd INTEGER UNIQUE, ack INTEGER NOT NULL DEFAULT 0,
            CHECK(fd IS NULL OR armed=1), CHECK(ack=0 OR fd IS NOT NULL))""",
        "CREATE INDEX by_order ON jobs(orderId,seq)",
        "CREATE INDEX pending ON jobs(seq) WHERE fd IS NULL",
        "CREATE INDEX unacked ON jobs(seq) WHERE ack=0"
    ))
    private val db get() = store.writableDatabase
    fun enqueue(input: Receipt, hook: (Point)->Unit = {}): Boolean {
        val raw = input.encode()
        val r = Receipt.decode(raw)
        val inserted = db.atomic {
            db.rawQuery("SELECT payload FROM jobs WHERE event=?", arrayOf(r.event)).use {
                if (it.moveToFirst()) {
                    require(it.getString(0) == raw) { "Конфликт ключа операции" }
                    return@atomic false
                }
            }
            val ledger = Ledger()
            db.rawQuery("SELECT payload FROM jobs WHERE orderId=? ORDER BY seq", arrayOf(r.order)).use {
                while (it.moveToNext()) ledger.book(Receipt.decode(it.getString(0)))
            }
            ledger.book(r)
            db.execSQL("INSERT INTO jobs(event,orderId,payload) VALUES(?,?,?)",
                arrayOf(r.event,r.order,raw))
            true
        }
        if (inserted) hook(Point.RESERVED)
        return inserted
    }

    // One writer in this Android process. An existing intent is NEVER re-issued.
    fun step(hook: (Point)->Unit = {}): Outcome = synchronized(writer) {
        // This lab archive is dedicated to this writer. Any unaccounted document
        // or archive rollback blocks issuance, including after app data loss.
        val head = db.atomic {
            val head = db.rawQuery("SELECT event,payload,armed FROM jobs WHERE fd IS NULL ORDER BY seq LIMIT 1",null).use {
                if (!it.moveToFirst()) return@atomic null
                Triple(it.getString(0),it.getString(1),it.getInt(2)==1)
            }
            if (!head.third) {
                val last = db.number("SELECT coalesce(max(fd),0) FROM jobs")
                if (fn.last() != last || fn.count() != last) return@atomic head to false
                db.execSQL("UPDATE jobs SET armed=1 WHERE event=?",arrayOf(head.first))
            }
            head to true
        } ?: return@synchronized Outcome.IDLE
        if (!head.second) return@synchronized Outcome.REVIEW
        val (event,raw,armed) = head.first
        require(Receipt.decode(raw).event == event)
        if (!armed) {
            hook(Point.ARMED)
            fn.issue(raw)
            hook(Point.ISSUED)
        }
        val fd = fn.find(raw) ?: return@synchronized Outcome.REVIEW
        val previous = db.number("SELECT coalesce(max(fd),0) FROM jobs")
        if (fd != previous + 1 || fd != fn.last() || fn.count() != fd) return@synchronized Outcome.REVIEW
        db.execSQL("UPDATE jobs SET fd=? WHERE event=? AND fd IS NULL",arrayOf<Any>(fd,event))
        hook(Point.STORED)
        Outcome.DONE
    }

    fun report(send: (Proof)->Proof, hook: (Point)->Unit = {}): Boolean {
        val proof = db.rawQuery("SELECT event,fd FROM jobs WHERE ack=0 AND fd IS NOT NULL ORDER BY seq LIMIT 1",null).use {
            if (!it.moveToFirst()) return false
            Proof(it.getString(0),it.getLong(1))
        }
        require(send(proof) == proof)
        hook(Point.RECEIVED)
        db.execSQL("UPDATE jobs SET ack=1 WHERE event=? AND fd=?",arrayOf<Any>(proof.event,proof.fd))
        return true
    }
    fun stats() = db.rawQuery("""SELECT count(CASE WHEN armed=0 THEN 1 END),
        count(CASE WHEN armed=1 AND fd IS NULL THEN 1 END), count(fd),
        count(CASE WHEN fd IS NOT NULL AND ack=0 THEN 1 END) FROM jobs""",null).use {
        it.moveToFirst()
        Stats(it.getLong(0), it.getLong(1), it.getLong(2), it.getLong(3))
    }
    override fun close() = store.close()
    companion object { private val writer = Any() }
}
