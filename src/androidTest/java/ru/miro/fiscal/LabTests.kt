package ru.miro.fiscal

import android.app.Instrumentation
import android.os.Bundle
import android.os.Process
import java.util.concurrent.Executors

class LabTests : Instrumentation() {
    private lateinit var args: Bundle
    override fun onCreate(arguments: Bundle) {
        args=arguments
        start()
    }
    override fun onStart() {
        val result=runCatching {
            val mode=args.getString("mode")!!
            val p=Point.valueOf(args.getString("point") ?: "RESERVED")
            val name="test-$p"
            val site = targetContext.getSharedPreferences(name,0)
            fun accept(proof: Proof): Proof {
                val prior = site.getLong(proof.event,0)
                check(prior == 0L || prior == proof.fd)
                check(site.edit().putLong(proof.event,proof.fd)
                    .putInt("calls",site.getInt("calls",0)+1).commit())
                return proof
            }
            if (mode!="recover") {
                check(site.edit().clear().commit())
                targetContext.deleteDatabase("$name.queue")
                targetContext.deleteDatabase("$name.fn")
            }
            FakeFn(targetContext,name).use { fn ->
                Terminal(targetContext,name,fn).use { t ->
                    val sale=Demo.sale("one")
                    when (mode) {
                        "kill" -> {
                            val hook: (Point)->Unit = {
                                if (it==p) Process.killProcess(Process.myPid())
                            }
                            t.enqueue(sale,hook)
                            t.step(hook)
                            t.report(::accept,hook)
                            error("Process survived")
                        }
                        "recover" -> {
                            check(!t.enqueue(sale))
                            if (p==Point.ARMED) {
                                check(fn.count()==0L)
                                repeat(3) { check(t.step()==Outcome.REVIEW) }
                                check(t.stats().uncertain==1L && fn.count()==0L)
                            } else {
                                val expected = when (p) {
                                    Point.RESERVED -> Stats(1,0,0,0)
                                    Point.ISSUED -> Stats(0,1,0,0)
                                    else -> Stats(0,0,1,1)
                                }
                                check(t.stats()==expected)
                                check(fn.count()==if (p==Point.RESERVED) 0L else 1L)
                                repeat(3) { t.step(); t.report(::accept) }
                                check(site.getLong("one",0)==1L)
                                check(site.getInt("calls",0)==if (p==Point.RECEIVED) 2 else 1)
                                check(fn.count()==1L && t.stats()==Stats(0,0,1,0))
                            }
                        }
                        "stress" -> {
                            val pool=Executors.newFixedThreadPool(8)
                            try {
                                val tasks=List(4000) { i -> pool.submit<Boolean> {
                                    val inserted=t.enqueue(Demo.sale("stress-${i%400}"))
                                    if (inserted) check(t.step()==Outcome.DONE)
                                    inserted
                                } }
                                check(tasks.count { it.get() }==400)
                                check(t.stats()==Stats(0,0,400,400))
                                check(fn.count()==400L)
                                while (t.report(::accept)) { }
                                check(site.all.size==401 && site.getInt("calls",0)==400)
                            } finally { pool.shutdownNow() }
                        }
                        "suite" -> suite(t,fn)
                        else -> error("mode")
                    }
                    "$mode $p ${t.stats()} archive=${fn.count()}"
                }
            }
        }
        finish(if (result.isSuccess) -1 else 0,Bundle().apply {
            putString("report",result.fold({"PASS $it"},{"FAIL "+it.stackTraceToString()}))
        })
    }

    private fun suite(t: Terminal,fn: FakeFn) {
        verifyPlans()
        val batch=Demo.cycle()
        check(batch.size==22 && installments(10001,12).sum()==10001L)
        batch.forEach { check(t.enqueue(it)) }
        batch.forEach { check(!t.enqueue(it)) }
        fun invalid(block:()->Unit) {
            check(runCatching(block).exceptionOrNull() is IllegalArgumentException)
        }
        val license=batch.first().lines[1]
        invalid { t.enqueue(batch.first().copy(order="X")) }
        invalid { t.enqueue(Receipt("over","A",1,listOf(license.copy(amount=1)),"pay")) }
        invalid { t.enqueue(Receipt("other","C",5000,listOf(license),"pay")) }
        invalid { t.enqueue(batch.last().copy(event="twice")) }
        invalid { t.enqueue(batch[1].copy(event="extra")) }
        invalid { t.enqueue(Receipt("missing","empty",0,listOf(license.copy(offset=5000)))) }
        invalid { t.enqueue(batch.first().copy(electronic=1)) }
        invalid { t.enqueue(Receipt("bad","X",5000,listOf(license.copy(method=Method.PREPAY_PART)))) }
        invalid { t.enqueue(Receipt("swap","A",5000,listOf(license.copy(item=Demo.rights.copy(supplier=null))))) }
        invalid { Demo.support.supplier!!.copy(inn="0000000017") }
        val pool=Executors.newFixedThreadPool(8)
        try {
            val jobs=List(400) { i -> pool.submit<Boolean> { t.enqueue(Demo.sale("sale-${i%40}")) } }
            check(jobs.count { it.get() }==40)
            val runs=List(100) { pool.submit<Outcome> { t.step() } }
            check(runs.count { it.get()==Outcome.DONE }==62)
        } finally { pool.shutdownNow() }
        check(fn.count()==62L)
        invalid { t.report({it.copy(fd=42)}) }
        check(t.stats().waiting==62L)
        val seen=mutableSetOf<Proof>()
        while (t.report({ check(seen.add(it)); it })) { }
        check(seen.size==62 && t.stats()==Stats(0,0,62,0))
        batch.forEach { check(fn.find(it.encode())!=null) }
        val extra=Demo.sale("ambiguous")
        t.enqueue(extra)

        // Deliberate external corruption for a job already at the intent boundary.
        runCatching { t.step { if (it==Point.ARMED) error("stop") } }
        fn.issue(extra.encode())
        fn.issue(extra.encode())
        check(t.step()==Outcome.REVIEW && fn.count()==64L && t.stats().uncertain==1L)
        targetContext.deleteDatabase("fresh.queue")
        Terminal(targetContext,"fresh",fn).use { fresh ->
            fresh.enqueue(batch.first())
            check(fresh.step()==Outcome.REVIEW && fn.count()==64L)
        }
    }
}
