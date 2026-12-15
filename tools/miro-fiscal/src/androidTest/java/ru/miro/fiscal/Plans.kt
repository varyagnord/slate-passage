package ru.miro.fiscal

fun verifyPlans() {
    val email="preview@example.invalid"
    val smoke=Receipt("payment-1","order-1",1000,listOf(Line(
        Item("module","Право использования модуля «Визитка магазина в Schema.org»",1000,
            Subject.RIGHT,Vat.EXEMPT),Method.SETTLE,1000)))
    fun Receipt.preview()=plan(Issuer.MSPOS,email,2,1)
    val p=smoke.preview()
    check(p.payments==mapOf(1 to "10.00") && p.sno1055==2 && p.recType==1)
    check(p.internet==mapOf(1008 to email,1125 to "1",1187 to "miropencart.ru",1011 to "2"))
    check(p.items.single().run { subject1212==9 && method1214==4 && taxNum==5 && agent1222==null && supplier1224.isEmpty() })
    for(route in listOf(Issuer.CLOUD_CHECKS,Issuer.CLOUD_KASSIR))
        check(runCatching { smoke.plan(route,email,2,1) }.isFailure)
    check(runCatching { smoke.plan(Issuer.MSPOS,email,1,1) }.isFailure)
    check(runCatching { smoke.plan(Issuer.MSPOS,email,2,2) }.isFailure)
    check(runCatching { smoke.plan(Issuer.MSPOS,"",2,1) }.isFailure)
    check(runCatching { Demo.sale("unsupported").preview() }.isFailure)
    val ledger=mutableMapOf<String,Ledger>()
    val cycle=Demo.cycle().map { r ->
        val modified=r.copy(lines=r.lines.map { l ->
            if(l.item==Demo.own) l.copy(item=l.item.copy(vat=Vat.EXEMPT)) else l
        })
        ledger.getOrPut(r.order){ Ledger() }.book(modified)
        modified.event to modified.preview()
    }.toMap()
    val mix=cycle.getValue("pay").items
    check(mix.map{it.agent1222}==listOf(64,32,null))
    check(mix.map{it.supplier1224[1226]}==listOf(Demo.support.supplier!!.inn,Demo.rights.supplier!!.inn,null))
    check(mix.map{it.method1214}==listOf(1,4,4))
    check(cycle.getValue("start").items.single().method1214==2)
    check(cycle.getValue("final").payments==mapOf(1 to "15.00",3 to "15.00"))
    check(cycle.filterKeys{it.startsWith("month-")}.values.map{ it.payments.getValue(3).toBigDecimal() }
        .reduce {a,b->a+b}.toPlainString()=="100.01")
    for(id in listOf("return1","return2","back","unused")) check(cycle.getValue(id).recType==3)
}
