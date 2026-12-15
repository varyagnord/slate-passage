package ru.miro.fiscal

object Demo {
    // Synthetic test fixtures, no customer information.
    val support = Item("help","Поддержка",10001,Subject.SERVICE,Vat.EXEMPT,
        Supplier(Role.AGENT,"0000000018","Тест А","+70000000001"))
    val rights = Item("rights","Лицензия",5000,Subject.RIGHT,Vat.ZERO,
        Supplier(Role.COMMISSION,"0000000025","Тест Б","+70000000002"))
    val own = Item("own","Установка",3000,Subject.SERVICE,Vat.RATE_22)
    fun sale(id: String) = Receipt(id,id,3000,listOf(Line(own,Method.SETTLE,3000)))
    fun cycle(): List<Receipt> {
        val pre = Line(support,Method.PREPAY_FULL,10001)
        val license = Line(rights,Method.SETTLE,5000)
        val setup = Line(own,Method.SETTLE,3000)
        val stages = installments(10001,12)
        return buildList {
            add(Receipt("pay","A",18001,listOf(pre,license,setup)))
            stages.forEachIndexed { i,x ->
                add(Receipt("month-$i","A",0,listOf(Line(support,Method.SETTLE,x,x))))
            }
            add(Receipt("return1","A",1200,listOf(license.copy(amount=1200)),"pay"))
            add(Receipt("return2","A",3800,listOf(license.copy(amount=3800)),"pay"))
            add(Receipt("start","B",1000,listOf(Line(own,Method.PREPAY_PART,1000))))
            add(Receipt("next","B",500,listOf(Line(own,Method.PREPAY_PART,500))))
            add(Receipt("final","B",1500,listOf(setup.copy(offset=1500))))
            add(Receipt("back","B",3000,listOf(setup),"final"))
            add(Receipt("advance","C",10001,listOf(pre)))
            add(Receipt("used","C",0,listOf(Line(support,Method.SETTLE,2000,2000))))
            add(Receipt("unused","C",8001,listOf(pre.copy(amount=8001)),"advance"))
        }
    }
}
