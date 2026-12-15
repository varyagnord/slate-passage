package ru.miro.probe;

import org.json.*;
import java.math.BigDecimal;

final class Preview {
    private static void require(boolean valid) {
        if(!valid) throw new IllegalArgumentException("Invalid receipt");
    }
    private static void money(Object value) {
        require(value instanceof Number && new BigDecimal(value.toString()).compareTo(BigDecimal.TEN)==0);
    }
    final String label, ffd;
    final long at;
    Preview(JSONObject d) throws JSONException {
        require("live".equals(d.get("mode")) && "smoke".equals(d.get("scope"))
            && "cloud_checks".equals(d.get("route")) && "2900000310".equals(d.get("issuer"))
            && Boolean.FALSE.equals(d.get("openOrder")) && Integer.valueOf(1000).equals(d.get("amount"))
            && Integer.valueOf(1).equals(d.get("tax")) && d.get("vat")==JSONObject.NULL);
        for(String flag:new String[]{"direct","buyerReady","release","cards"})
            require(Boolean.TRUE.equals(d.get(flag)));
        JSONObject r=d.getJSONObject("receipt");
        require(r.length()==8 && r.getJSONArray("Items").length()==1 && r.getJSONObject("amounts").length()==1);
        JSONObject i=r.getJSONArray("Items").getJSONObject(0);
        label=i.getString("label");
        require(i.length()==8 && label.equals("Право использования модуля «"+d.getString("title")+"»")
            && label.length()<=128 && i.get("vat")==JSONObject.NULL && "шт".equals(i.get("measurementUnit"))
            && Integer.valueOf(1).equals(i.get("quantity")) && Integer.valueOf(4).equals(i.get("method"))
            && Integer.valueOf(9).equals(i.get("object")));
        money(i.get("price"));
        money(i.get("amount"));
        money(r.getJSONObject("amounts").get("electronic"));
        require("miropencart.ru".equals(r.get("calculationPlace")) && Boolean.TRUE.equals(r.get("isInternetPayment"))
            && "preview@example.invalid".equals(r.get("email")) && Boolean.FALSE.equals(r.get("isBso"))
            && Integer.valueOf(1).equals(r.get("taxationSystem")) && Integer.valueOf(2).equals(r.get("russiaTimeZone")));
        ffd=d.getString("ffd");
        at=d.getLong("at");
    }
}
