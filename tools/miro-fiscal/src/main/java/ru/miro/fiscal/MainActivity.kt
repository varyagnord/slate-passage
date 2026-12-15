package ru.miro.fiscal

import android.app.Activity
import android.graphics.Color
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.os.Bundle
import android.widget.*
import java.util.concurrent.Executors

class MainActivity : Activity() {
    private val worker = Executors.newSingleThreadExecutor()
    private fun dp(v:Int) = (v * resources.displayMetrics.density).toInt()
    private fun card(color:Int) = GradientDrawable().apply { setColor(color); cornerRadius=dp(14).toFloat() }
    override fun onCreate(state:Bundle?) {
        super.onCreate(state)
        val ink = Color.rgb(19,36,64)
        val blue = Color.rgb(32,73,194)
        window.statusBarColor = ink
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(18),dp(22),dp(18),dp(20))
        }
        setContentView(ScrollView(this).apply {
            setBackgroundColor(Color.rgb(241,245,251))
            addView(box)
        })
        fun label(s:String,size:Int,color:Int=ink,bold:Boolean=false) = TextView(this).apply {
            text=s
            textSize=size.toFloat()
            setTextColor(color)
            if (bold) setTypeface(typeface,Typeface.BOLD)
            setPadding(0,dp(6),0,dp(6))
            box.addView(this)
        }
        label("МИР OPENCART   /   СТЕНД",13,blue,true)
        label("Журнал кассы",26,ink,true)
        label("Работает имитатор ФН. Продаж и отправки чеков в ОФД нет.",15)
        val summary = label("Чтение журнала…",17,ink,true).apply {
            background=card(Color.WHITE)
            setPadding(dp(16),dp(16),dp(16),dp(16))
            setLineSpacing(dp(6).toFloat(),1f)
        }
        label("Контрольный сценарий",18,ink,true)
        label("Два поставщика и своя услуга, 12 этапов поддержки, доплата и возвраты. Повторный запуск проверяет защиту от дублей.",15)
        val button = Button(this).apply {
            text="Запустить проверку"
            isAllCaps=false
            background=card(blue)
            setTextColor(Color.WHITE)
            minHeight=dp(52)
            box.addView(this)
        }
        val result = label("",15)
        fun refresh(run:Boolean) {
            button.isEnabled=false
            worker.execute {
                val status = runCatching {
                    FakeFn(applicationContext,"demo").use { fn ->
                        Terminal(applicationContext,"demo",fn).use { t ->
                            val old=fn.count()
                            if (run) {
                                Demo.cycle().forEach { t.enqueue(it) }
                                while (t.step()==Outcome.DONE) { }
                                while (t.report({it})) { }
                            }
                            val s=t.stats()
                            check(fn.count()==s.proven && s.uncertain==0L && (!run || s.proven==Demo.cycle().size.toLong()))
                            "Документов в ФН     ${s.proven}\nВ очереди     ${s.queued}\nТребуют сверки     ${s.uncertain}\nЖдут ответа сайта     ${s.waiting}" to
                                if (!run) "" else "Проверка пройдена. Новых документов — ${s.proven-old}."
                        }
                    }
                }
                runOnUiThread {
                    if (!isDestroyed) {
                        val (info,message) = status.getOrDefault("Требуется сверка" to "Проверка остановлена. Проверьте журнал.")
                        summary.text=info
                        result.text=message
                        button.isEnabled=status.isSuccess
                    }
                }
            }
        }
        button.setOnClickListener { refresh(true) }
        refresh(false)
    }
    override fun onDestroy() { worker.shutdown(); super.onDestroy() }
}
