package ru.miro.probe;

import android.app.Instrumentation;
import android.os.Bundle;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import org.json.JSONObject;

public final class PreviewTests extends Instrumentation {
    public void onCreate(Bundle args) { start(); }
    public void onStart(){
        Bundle out=new Bundle();
        try(BufferedReader reader=new BufferedReader(new InputStreamReader(
                getContext().getAssets().open("preview.json"),"UTF-8"))){
            String raw=reader.readLine();
            org.json.JSONArray report=new org.json.JSONArray()
                .put(new JSONObject().put("Tag",1021).put("Val","Кассир Тестов"))
                .put(new JSONObject().put("Tag",1203).put("Val","123456789047"));
            if(!"Кассир Тестов".equals(ClosingReport.parse(report,"123456789047"))
                || ClosingReport.parse(report,"123456789046")!=null
                || ClosingReport.parse(new org.json.JSONArray().put(report.get(0)),"123456789047")!=null
                || !"Кассир Тестов".equals(ClosingReport.parse(new org.json.JSONArray().put(report.get(0)),"123456789047",true))
                || ClosingReport.parse(report,"000000000000",true)!=null
                || ClosingReport.parse(report.put(report.get(1)),"123456789047")!=null)
                throw new AssertionError("Invalid cashier validation");
            EngineTests.run(getContext());
            SubscriptionTests.run();
            NpdOffsetTests.run();
            new Preview(new JSONObject(raw));
            Object[][] changes={{0,"route","mspos"},{0,"openOrder",true},{0,"issuer",""},
                {0,"direct",false},{0,"buyerReady",false},{0,"tax",2},{0,"amount",999},
                {1,"calculationPlace","example.invalid"},{1,"email",""},{1,"isInternetPayment",false},
                {1,"russiaTimeZone",3},{1,"taxationSystem",2},{2,"vat",0},{2,"method",1},
                {2,"object",1},{2,"quantity",2},{2,"price",9.99},{2,"amount",10.01},
                {2,"AgentSign",6},{3,"electronic",0}};
            for(Object[] change:changes){
                JSONObject d=new JSONObject(raw),r=d.getJSONObject("receipt");
                JSONObject[] nodes={d,r,r.getJSONArray("Items").getJSONObject(0),r.getJSONObject("amounts")};
                nodes[(int)change[0]].put((String)change[1],change[2]);
                try{new Preview(d);throw new AssertionError((String)change[1]);}
                catch(IllegalArgumentException expected){ }
            }
            out.putString("result","PASS valid + "+changes.length+" rejected");
            finish(-1,out);
        }catch(Throwable failure){
            out.putString("result",failure.getClass().getName());
            finish(0,out);
        }
    }
}
