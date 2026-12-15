package ru.miro.fiscal

import java.math.BigDecimal

// Semantic document for the simulator. No Binder calls. FFD values and vendor enums
// are deliberately kept separate. Never infer the payment route from the tax code.
enum class Issuer { CLOUD_CHECKS, CLOUD_KASSIR, MSPOS }

data class LinePlan(
    val title:String, val amount:String, val subject1212:Int, val method1214:Int,
    val taxNum:Int, val agent1222:Int?, val supplier1224:Map<Int,String>
)
data class FiscalPlan(
    val recType:Int, val sno1055:Int, val internet:Map<Int,String>,
    val items:List<LinePlan>, val payments:Map<Int,String>
)

private fun rub(x:Long) = BigDecimal.valueOf(x,2).toPlainString()

fun Receipt.plan(issuer:Issuer, contact:String, registeredMask:Int, cpTax:Int):FiscalPlan {
    require(issuer==Issuer.MSPOS && cpTax==1 && registeredMask==2)
    require(contact.length<=64 && contact.matches(Regex("[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+[.][a-zA-Z]{2,}")))
    val receipt=Receipt.decode(encode())
    val items=receipt.lines.map { line ->
        val item=line.item
        require(item.title.length<=128 && item.title.none { it.isISOControl() })
        val supplier=item.supplier
        val details=if (supplier==null) emptyMap() else {
            require(supplier.name.length<=256 && supplier.name.none { it.isISOControl() })
            mapOf(1225 to supplier.name,1226 to supplier.inn,1171 to supplier.phone)
        }
        LinePlan(item.title,rub(line.amount),
            when(item.subject){Subject.GOODS->1;Subject.SERVICE->4;Subject.RIGHT->9},
            when(line.method){Method.PREPAY_FULL->1;Method.PREPAY_PART->2;Method.SETTLE->4},
            when(item.vat){
                Vat.EXEMPT->5
                Vat.ZERO->4
                else->throw IllegalArgumentException("Для этого НДС нет проверенной таблицы драйвера")
            },
            when(supplier?.role){null->null;Role.ATTORNEY->16;Role.COMMISSION->32;Role.AGENT->64},
            details)
    }
    val tender=mutableMapOf<Int,String>()
    if(electronic>0) tender[1]=rub(electronic)
    val advance=receipt.lines.sumOf { it.offset }
    if(advance>0) tender[3]=rub(advance)
    return FiscalPlan(if(refundOf==null) 1 else 3,2,
        mapOf(1008 to contact,1125 to "1",1187 to "miropencart.ru",1011 to "2"),items,tender)
}
