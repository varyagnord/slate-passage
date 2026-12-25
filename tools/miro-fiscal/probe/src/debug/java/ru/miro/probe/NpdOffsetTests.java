package ru.miro.probe;

import org.json.*;
import static ru.miro.probe.EngineTests.check;
import static ru.miro.probe.Shift.Action.*;

final class NpdOffsetTests {
    static JSONObject sample()throws Exception{
        JSONObject item=new JSONObject().put("price",150.07).put("amount",150.07).put("quantity",1)
            .put("label","Агентское вознаграждение по заказу 01234567-89ab-7abc-8000-0123456789ab")
            .put("vat",JSONObject.NULL).put("unitCode",0).put("object",11).put("method",4);
        JSONObject receipt=new JSONObject().put("Items",new JSONArray().put(item)).put("taxationSystem",1)
            .put("email","author@example.org").put("customerInfo","Тест").put("isBso",false)
            .put("calculationPlace","miropencart.ru").put("isInternetPayment",true).put("russiaTimeZone",2)
            .put("amounts",new JSONObject().put("provision",150.07));
        return new JSONObject().put("receipt",receipt).put("kind","Income").put("source","mspos-npd-offset-v3")
            .put("id","12345678-0000-4000-8000-0123456789ab").put("amount",15007);
    }
    static void run()throws Exception{
        ReceiptEngine.Job job=Exchange.decode(sample());
        EngineTests fake=new EngineTests();
        fake.opened=true;
        fake.expected="150.07";
        check(fake.tick(0,job,false)==ACCEPT && fake.rec==1 && fake.payment==4 &&
            fake.subject==11 && fake.methodCode==4 && fake.fd==118 && job.lines.get(0).supplier==null);
        int commands=fake.calls.size();
        check(fake.tick(0,job,false)==REVIEW && fake.calls.size()==commands);
        for(int i=1;i<=commands;i++){
            EngineTests fault=new EngineTests();
            fault.fail=i;
            fault.opened=true;
            fault.expected=fake.expected;
            try{fault.tick(0,job,false);throw new AssertionError();}
            catch(java.io.IOException expected){}
            check(fault.tick(0,job,false)==REVIEW && fault.calls.size()==i);
        }
        Object[][] changes={{0,"id","bad"},{0,"kind","Expense"},{0,"kind","IncomeReturn"},{0,"source","mspos"},
            {0,"amount",15008},{0,"amount",15007.2},{1,"email","bad"},{1,"customerInfo"," "},{1,"taxationSystem",0},
            {1,"calculationPlace","other"},{1,"russiaTimeZone",3},{1,"isBso",true},{1,"isInternetPayment",false},
            {2,"AgentSign",64},{2,"PurveyorData",new JSONObject()},{2,"method",1},{2,"object",4},{2,"vat",5},
            {2,"label","Услуга"},{2,"quantity",2},{2,"unitCode",1},{2,"price",150.071},{2,"amount",150},
            {3,"electronic",0},{3,"advancePayment",0},{3,"provision",150.08},{3,"provision","150.07"}};
        for(Object[] change:changes){
            JSONObject d=sample(),r=d.getJSONObject("receipt");
            JSONObject[] nodes={d,r,r.getJSONArray("Items").getJSONObject(0),r.getJSONObject("amounts")};
            nodes[(int)change[0]].put((String)change[1],change[2]);
            try{Exchange.decode(d);throw new AssertionError((String)change[1]);}
            catch(IllegalArgumentException|JSONException expected){}
        }
    }
}
