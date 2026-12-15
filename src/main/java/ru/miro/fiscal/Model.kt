package ru.miro.fiscal

import org.json.JSONArray
import org.json.JSONObject

private const val LIMIT = 999_999_999_99L
private fun key(s: String) = require(s.matches(Regex("[a-zA-Z0-9._:-]{1,96}")))
enum class Subject { GOODS, SERVICE, RIGHT }
enum class Method { PREPAY_FULL, PREPAY_PART, SETTLE }
enum class Role { AGENT, COMMISSION, ATTORNEY }
enum class Vat { EXEMPT, ZERO, RATE_5, RATE_7, RATE_10, RATE_22 }

data class Supplier(val role: Role, val inn: String, val name: String, val phone: String) {
    init {
        require(inn.matches(Regex("[0-9]{10}([0-9]{2})?")) && inn.toSet().size > 1)
        fun checkDigit(weights: List<Int>) = weights.mapIndexed { i,w -> w * inn[i].digitToInt() }.sum() % 11 % 10 == inn[weights.size].digitToInt()
        val base = listOf(2,4,10,3,5,9,4,6,8)
        require(if (inn.length == 10) checkDigit(base)
                else checkDigit(listOf(7)+base) && checkDigit(listOf(3,7)+base))
        require(name.isNotBlank() && phone.matches(Regex("\\+[0-9]{10,15}")))
    }
    fun json() = JSONArray(listOf(role.name, inn, name, phone))
}

// One distinct contract line per indivisible unit or service schedule.
data class Item(val id: String, val title: String, val price: Long, val subject: Subject,
                val vat: Vat, val supplier: Supplier? = null) {
    init { key(id); require(title.isNotBlank() && price in 1..LIMIT) }
    fun json() = JSONArray().put(id).put(title).put(price).put(subject.name).put(vat.name)
        .put(supplier?.json() ?: JSONObject.NULL)
}

data class Line(val item: Item, val method: Method, val amount: Long, val offset: Long = 0) {
    init {
        require(amount in 1..item.price && offset in 0..amount)
        require(offset == 0L || method == Method.SETTLE)
    }
    fun json() = JSONArray().put(item.json()).put(method.name).put(amount).put(offset)
    companion object {
        fun read(a: JSONArray): Line {
            val b = a.getJSONArray(0)
            val s = b.optJSONArray(5)?.let { Supplier(Role.valueOf(it.getString(0)), it.getString(1), it.getString(2), it.getString(3)) }
            val item = Item(b.getString(0), b.getString(1), b.getLong(2),
                Subject.valueOf(b.getString(3)), Vat.valueOf(b.getString(4)), s)
            return Line(item, Method.valueOf(a.getString(1)), a.getLong(2), a.getLong(3))
        }
    }
}

// event is the stable business key, never a delivery UUID. electronic is the
// independently confirmed incoming/outgoing payment, always unsigned.
data class Receipt(val event: String, val order: String, val electronic: Long,
                   val lines: List<Line>, val refundOf: String? = null) {
    init {
        key(order); key(event); refundOf?.let { key(it) }
        require(lines.size in 1..100 && lines.distinctBy { it.item.id }.size == lines.size)
        require(lines.sumOf { it.amount } <= LIMIT)
        require(electronic == lines.sumOf { it.amount - it.offset })
        require(refundOf == null || lines.all { it.offset == 0L })
    }
    fun encode(): String {
        val array = JSONArray()
        lines.forEach { array.put(it.json()) }
        return JSONArray().put(1).put(event).put(order).put(electronic)
            .put(array).put(refundOf ?: JSONObject.NULL).toString()
    }
    companion object {
        fun decode(raw: String): Receipt {
            val a = JSONArray(raw)
            val lines = a.getJSONArray(4)
            val r = Receipt(a.getString(1), a.getString(2), a.getLong(3),
                List(lines.length()) { Line.read(lines.getJSONArray(it)) },
                if (a.isNull(5)) null else a.getString(5))
            require(r.encode() == raw)
            return r
        }
    }
}

fun installments(total: Long, months: Int): List<Long> {
    require(months in 1..120 && total in months.toLong()..LIMIT)
    return List(months) { total/months + if (it < total%months) 1 else 0 }
}

// Replay only the current order, including durable pending reservations.
class Ledger {
    private class Account(val item: Item) {
        var delivered = 0L
        val advances = linkedMapOf<String, Long>()
        val sales = mutableMapOf<String, Long>()
        val methods = mutableMapOf<String, Method>()
    }
    private val accounts = mutableMapOf<String, Account>()
    fun book(r: Receipt) {
        for (line in r.lines) {
            val a = accounts.getOrPut(line.item.id) { Account(line.item) }
            require(a.item == line.item) { "Условия позиции изменились" }
            val amount = line.amount
            val remaining = a.item.price - a.delivered - a.advances.values.sum()
            val source = r.refundOf
            if (source != null) {
                require(a.methods[source] == line.method)
                val lots = if (line.method == Method.SETTLE) a.sales else a.advances
                val available = lots.getValue(source)
                require(amount <= available) { "Превышен остаток возврата" }
                lots[source] = available - amount
                // Refunded sales never reopen a delivered obligation.
                continue
            }
            a.methods[r.event] = line.method
            if (line.method == Method.SETTLE) {
                require(amount - line.offset <= remaining)
                var left = line.offset
                for (entry in a.advances.entries) {
                    val used = minOf(left, entry.value)
                    entry.setValue(entry.value - used)
                    left -= used
                }
                require(left == 0L) { "Недостаточно предоплаты" }
                a.delivered += amount
                a.sales[r.event] = amount
            } else {
                require(amount <= remaining)
                require((line.method == Method.PREPAY_FULL) == (amount == a.item.price))
                a.advances[r.event] = amount
            }
        }
    }
}
