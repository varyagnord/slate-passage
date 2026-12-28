package ru.miro.probe;

import java.math.BigDecimal;
import org.json.JSONObject;

/** Own remuneration only. No fallback to a sale, advance or cash payout. */
final class FeeOffset {
    static final String SOURCE="mspos-npd-offset-v3";

    static final String RETURN="mspos-fee-return-v1";

    private static void require(boolean valid){
        if(!valid)throw new IllegalArgumentException();
    }

    private static void money(Object value,int kopecks){
        require(value instanceof Number &&
            new BigDecimal(value.toString()).compareTo(BigDecimal.valueOf(kopecks,2))==0);
    }

    static ReceiptEngine.Job decode(JSONObject task)throws Exception{
        boolean reversed=RETURN.equals(task.get("source"));
        require(task.length()==5 && (reversed || SOURCE.equals(task.get("source"))) &&
            (reversed?"IncomeReturn":"Income").equals(task.get("kind")) && task.get("amount") instanceof Integer);
        int amount=task.getInt("amount");
        JSONObject receipt=task.getJSONObject("receipt");
        JSONObject paid=receipt.getJSONObject("amounts");
        require(receipt.length()==9 && paid.length()==1 && receipt.getJSONArray("Items").length()==1 &&
            Integer.valueOf(1).equals(receipt.get("taxationSystem")) &&
            "miropencart.ru".equals(receipt.get("calculationPlace")) &&
            Integer.valueOf(2).equals(receipt.get("russiaTimeZone")) &&
            Boolean.TRUE.equals(receipt.get("isInternetPayment")) && Boolean.FALSE.equals(receipt.get("isBso")) &&
            receipt.get("email") instanceof String && receipt.get("customerInfo") instanceof String &&
            !receipt.getString("customerInfo").trim().isEmpty());
        JSONObject item=receipt.getJSONArray("Items").getJSONObject(0);
        require(item.length()==8 && Integer.valueOf(1).equals(item.get("quantity")) &&
            Integer.valueOf(11).equals(item.get("object")) && Integer.valueOf(4).equals(item.get("method")) &&
            Integer.valueOf(0).equals(item.get("unitCode")) && item.get("vat")==JSONObject.NULL);
        money(paid.get("provision"),amount);
        money(item.get("price"),amount);
        money(item.get("amount"),amount);
        ReceiptEngine.Line fee=new ReceiptEngine.Line(amount,item.getString("label"),null,11,4,false);
        return new ReceiptEngine.Job(task.getString("source"),task.getString("id"),reversed,amount,receipt.getString("email"),
            new ReceiptEngine.Line[]{fee});
    }
}
