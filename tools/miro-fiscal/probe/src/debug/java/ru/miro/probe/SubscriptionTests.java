package ru.miro.probe;
import org.json.*;

final class SubscriptionTests {
    public static void main(String[] args) throws Exception { EngineTests.amounts(); run(); System.out.println("PASS subscription receipts 8 valid and 8 rejected"); }
    static void run() throws Exception {
        for(boolean agent:new boolean[]{false,true}) for(int type=0; type<4; type++){
            boolean service=type==1 || type==2, offset=type==2;
            JSONObject line=new JSONObject().put("label",service?"Техническая поддержка CRM":"Права на обновления ПО CRM")
                .put("price",10).put("quantity",1).put("amount",10).put("vat",JSONObject.NULL)
                .put("method",type==1?1:4).put("object",service?4:9).put("measurementUnit",service?"усл":"шт");
            if(agent)line.put("AgentSign",64).put("PurveyorData",new JSONObject().put("Name","ООО Тест").put("Phone","+70000000000").put("Inn","7707083893"));
            JSONObject receipt=new JSONObject().put("Items",new JSONArray().put(line))
                .put("email","test@example.invalid").put("taxationSystem",1).put("isBso",false)
                .put("calculationPlace","miropencart.ru").put("russiaTimeZone",2).put("isInternetPayment",true)
                .put("amounts",new JSONObject().put("electronic",offset?0:10).put("advancePayment",offset?10:0));
            JSONObject data=new JSONObject().put("receipt",receipt).put("kind",type==3?"IncomeReturn":"Income")
                .put("amount",1000).put("source","mspos").put("id","test");
            ReceiptEngine.Job job=Exchange.decode(data);
            ReceiptEngine.Line actual=job.lines.get(0);
            EngineTests fake=new EngineTests();fake.opened=true;
            if(fake.tick(0,job,false)!=Shift.Action.ACCEPT || fake.payment!=(offset?3:1) || fake.subject!=actual.subject || fake.methodCode!=actual.method)throw new AssertionError();
            if((actual.supplier!=null)!=agent || actual.subject!=(service?4:9) || actual.method!=(type==1?1:4) || job.refund!=(type==3))throw new AssertionError();
            receipt.getJSONObject("amounts").put("advancePayment",5);
            try{Exchange.decode(data);throw new AssertionError();}catch(IllegalArgumentException expected){}
        }
    }
}
