package ru.miro.probe;

import com.multisoft.drivers.fiscalcore.*;
import java.util.TimeZone;
import static ru.miro.probe.Shift.Action.*;

final class DriverTests extends IFiscalCore.Default {
    int document=117,type=5,emails,day,prints,sign,lines,method;
    boolean confirmed;
    String name="",inn="";
    static void check(boolean ok){if(!ok)throw new AssertionError();}
    public String GetAidlVersion(){return "1.39.195";}
    public boolean IsReady(){return true;}
    public String GetTaxId(IExceptionCallback cb){return "2900000310";}
    public String FNGetNumber(IExceptionCallback cb){return "0000000000000001";}
    public String GetRegNum(IExceptionCallback cb){return "0000000000000002";}
    public String GetSenderEmail(IExceptionCallback cb){return "site@example.invalid";}
    public int GetTimeZone(IExceptionCallback cb){return 2;}
    public int GetTaxation(IExceptionCallback cb){return 2;}
    public int GetCurrentFfdVersion(IExceptionCallback cb){return 3;}
    public int FNGetState(IExceptionCallback cb){return 3;}
    public int FNGetLastFDNumber(IExceptionCallback cb){return document;}
    public void QueryFiscalDocInfo(int n,IExceptionCallback cb){check(n==document);}
    public int FDI_GetDocType(IExceptionCallback cb){return type;}
    public long FDI_GetFiscalSign(){return document*31;}
    public long FNGetLastFiscalSign(IExceptionCallback cb){return FDI_GetFiscalSign();}
    public boolean FDI_GetConfirmFromOFD(IExceptionCallback cb){return confirmed;}
    public String GetUserName(IExceptionCallback cb){return name;}
    public String GetCashierTaxId(IExceptionCallback cb){return inn;}
    public void SetUserName(String v,IExceptionCallback cb){name=v;}
    public void SetCashierTaxId(String v,IExceptionCallback cb){inn=v;}
    private String timestamp(){
        java.text.SimpleDateFormat f=new java.text.SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'",java.util.Locale.US);
        f.setTimeZone(TimeZone.getTimeZone("UTC"));return f.format(new java.util.Date(System.currentTimeMillis()-1000));
    }
    public String GetDayOpenDateTime(IExceptionCallback cb){return timestamp();}
    private String archiveDate;
    public String FDI_GetDate(){
        if(archiveDate==null){
            java.text.SimpleDateFormat f=new java.text.SimpleDateFormat("yyyy-MM-dd'T'HH:mm:'00.000Z'",java.util.Locale.US);
            f.setTimeZone(TimeZone.getTimeZone("Europe/Moscow"));
            archiveDate=f.format(new java.util.Date());
        }
        return archiveDate;
    }
    public int GetDayState(IExceptionCallback cb){return day;}
    public void OpenDay(String v,IExceptionCallback cb){check(day==0 && name.equals(v));type=2;day=1;document++;}
    public void CloseDay(String v,IExceptionCallback cb){check(day==1 && name.equals(v));type=5;day=0;document++;}
    public void SetTaxationUsing(int v,IExceptionCallback cb){check(v==2);}
    public void ForcePrintForm(boolean v,IExceptionCallback cb){check(!v);prints++;}
    public void OpenRec(int v,IExceptionCallback cb){check(day==1 && v==(document==(fee?218:agent?120:119)?3:1));emails=lines=method=0;type=0;}
    boolean agent,fee,paid;
    public void SetSTLVTagAttribute(int tag,int[] tags,String[] values,IExceptionCallback cb){
        check(agent && lines==0 && tag==1224 && tags.length==2 && tags[0]==1171 && tags[1]==1225
            && values.length==2 && values[0].equals("+70000000000") && values[1].equals("ООО Тест"));
        method++;
    }
    public void SetTagAttribute(int t,String v,IExceptionCallback cb){
        check(type==0);
        if(t==1125)check(v.equals("1"));
        else if(t==1187)check(v.equals("miropencart.ru"));
        else if(t==1212)check(v.equals(fee?"11":"9"));
        else if(t==1214)check(v.equals("4"));
        else if(agent && t==1222)check(v.equals("64"));
        else if(agent && t==1226)check(v.equals("7707083893"));
        else throw new AssertionError();
        method++;
    }
    public void PrintRecItem(String qty,String price,String label,String sku,IExceptionCallback cb){
        check(qty.equals("1") && price.equals(fee?"150.07":"10.00") && label.contains(fee?"Агентское вознаграждение":"Schema.org"));lines++;
    }
    public void SendClientAddress(String email,IExceptionCallback cb){check(email.equals(fee?"author@example.org":"test@example.invalid"));emails++;}
    public String GetRecTotal(IExceptionCallback cb){return fee?"150.07":"10.00";}
    public void PrintRecItemPay(int kind,String amount,String text,IExceptionCallback cb){
        check(kind==(fee?4:1) && amount.equals(GetRecTotal(cb)) && !paid);
        paid=true;
    }
    public void CloseRec(IExceptionCallback cb){check(type==0 && emails==1 && prints==1 && lines==1 && method==(agent?7:4));check(paid);paid=false;prints=0;type=3;document++;}
    static void run(android.content.Context ctx)throws Exception{
        TimeZone before=TimeZone.getDefault();
        TimeZone.setDefault(TimeZone.getTimeZone("Europe/Moscow"));
        String db="isolated-sdk-test.db";
        ctx.deleteDatabase(db);
        try(LocalJournal j=new LocalJournal(ctx,db)){
            DriverTests fake=new DriverTests();
            String fn=fake.FNGetNumber(null);
            Driver driver=new Driver(fake,"Тестовый кассир","000000000000",fn,fake.GetRegNum(null));
            ReceiptEngine.Job job=new ReceiptEngine.Job("mspos","sale",false,1000,
                "Право использования модуля «Визитка магазина в Schema.org»","test@example.invalid");
            new ShiftLease(j).acquire(fn,117,false,true,true);
            check(SharedTerminal.cycle(driver,j,fn,0,job,false)==OPEN);
            check(SharedTerminal.cycle(driver,j,fn,0,job,false)==ACCEPT);
            check(!driver.confirmed(119,119*31));
            fake.confirmed=true;
            check(!driver.confirmed(119,7));
            check(driver.confirmed(119,119*31));
            check(!ReceiptEngine.Supplier.valid("7707083894"));
            check(!ReceiptEngine.Supplier.valid("2900000310"));
            fake.agent=true;
            org.json.JSONObject vendor=new org.json.JSONObject().put("Name","ООО Тест").put("Phone","+70000000000").put("Inn","7707083893");
            org.json.JSONObject item=new org.json.JSONObject().put("AgentSign",64).put("PurveyorData",vendor)
                .put("label","Право использования модуля «Визитка магазина в Schema.org»")
                .put("price",10).put("quantity",1).put("amount",10).put("vat",org.json.JSONObject.NULL)
                .put("method",4).put("object",9).put("measurementUnit","шт");
            org.json.JSONObject receipt=new org.json.JSONObject().put("Items",new org.json.JSONArray().put(item))
                .put("email","test@example.invalid").put("taxationSystem",1).put("isBso",false)
                .put("calculationPlace","miropencart.ru").put("russiaTimeZone",2).put("isInternetPayment",true)
                .put("amounts",new org.json.JSONObject().put("electronic",10));
            org.json.JSONObject jobData=new org.json.JSONObject().put("source","mspos").put("amount",1000).put("receipt",receipt);
            for(int subject:new int[]{3,4}) for(int method:new int[]{1,4}){
                org.json.JSONObject sample=new org.json.JSONObject(jobData.toString())
                    .put("id","90000000-0000-0000-0000-000000000001").put("source","mspos-exchange-v1").put("kind","Income");
                org.json.JSONObject body=sample.getJSONObject("receipt");
                body.getJSONObject("amounts").put("advancePayment",method==4?10:0).put("electronic",method==1?10:0);
                org.json.JSONObject line=body.getJSONArray("Items").getJSONObject(0);
                line.put("object",subject).put("method",method).put("label","Установка модуля").put("measurementUnit",subject==4?"усл":"шт");
                check(Exchange.decode(sample).lines.get(0).subject==subject);
                sample.put("kind","IncomeReturn");
                if(method==1)check(Exchange.decode(sample).refund);
                else try{Exchange.decode(sample);throw new AssertionError();}catch(IllegalArgumentException expected){}
                sample.put("kind","Income");
                line.remove("AgentSign");line.remove("PurveyorData");
                try{Exchange.decode(sample);throw new AssertionError();}catch(IllegalArgumentException expected){}
            }
            for(boolean refund:new boolean[]{false,true}){
                jobData.put("kind",refund?"IncomeReturn":"Income").put("id",refund?"refund":"agent");
                item.put("AgentSign",6);
                try{ Exchange.decode(jobData);throw new AssertionError(); }catch(IllegalArgumentException expected){}
                item.put("AgentSign",64);
                vendor.put("Inn","500100732259");
                check(Exchange.decode(jobData).lines.get(0).supplier.inn.equals("500100732259"));
                vendor.put("Inn","7707083893");
                ReceiptEngine.Job a=Exchange.decode(jobData);
                check(SharedTerminal.cycle(driver,j,fn,0,a,false)==ACCEPT);
            }
            check(SharedTerminal.cycle(driver,j,fn,Shift.ROTATE,null,false)==CLOSE);
            check(fake.document==122);
            ManualReturn handoff=new ManualReturn();
            fake.day=1;fake.type=2;fake.document=123;
            check(!handoff.resume(driver,j,fn,0));
            check(!handoff.resume(driver,j,fn,60000));
            fake.day=0;fake.type=5;fake.document=124;fake.confirmed=false;
            check(!handoff.resume(driver,j,fn,70000));
            check(!handoff.resume(driver,j,fn,100000));
            fake.confirmed=true;
            j.put("task","unresolved");
            check(!handoff.resume(driver,j,fn,140000));
            j.put("task",null);
            check(!handoff.resume(driver,j,fn,150000));
            check(!handoff.resume(driver,j,fn,179999));
            check(handoff.resume(driver,j,fn,180000));
            check(new ShiftLease(j).owns(fn,124,false));
            check(fake.document==124 && fake.day==0);
            fake.document=125;fake.type=3;
            check(!handoff.resume(driver,j,fn,200000));
            check(!handoff.resume(driver,j,fn,250000));
            check(new ShiftLease(j).owns(fn,124,false));
            DriverTests offset=new DriverTests();
            offset.fee=true; offset.document=217;
            offset.day=1;
            Driver bridge=new Driver(offset,"Тестовый кассир","000000000000",fn,offset.GetRegNum(null));
            org.json.JSONObject task=NpdOffsetTests.sample();
            if(java.util.Arrays.asList(ctx.getAssets().list("")).contains("offset.json")){
                try(java.io.BufferedReader in=new java.io.BufferedReader(new java.io.InputStreamReader(
                        ctx.getAssets().open("offset.json"),"UTF-8"))){
                    task=new org.json.JSONObject(in.readLine());
                    check(!task.getString("id").equals(NpdOffsetTests.sample().getString("id")));
                    android.util.Log.i("OffsetStand","Synthetic PostgreSQL task loaded");
                }
            }
            ReceiptEngine.Job feeJob=Exchange.decode(task);
            check(ReceiptEngine.tick(bridge,j,true,0,feeJob,false)==ACCEPT);
            check(offset.document==218 && j.proof(feeJob.operation)[0]==218);
            check(ReceiptEngine.tick(bridge,j,true,0,feeJob,false)==REVIEW && offset.document==218);
            task.put("source",FeeOffset.RETURN).put("id",java.util.UUID.randomUUID().toString());
            try{ Exchange.decode(task); throw new AssertionError(); }catch(IllegalArgumentException expected){}
            task.put("kind","IncomeReturn");
            ReceiptEngine.Job reversal=Exchange.decode(task);
            check(reversal.refund && reversal.commission);
            check(ReceiptEngine.tick(bridge,j,true,0,reversal,false)==ACCEPT);
            check(offset.document==219 && j.proof(reversal.operation)[0]==219);
            check(ReceiptEngine.tick(bridge,j,true,0,reversal,false)==REVIEW && offset.document==219);
        }finally{TimeZone.setDefault(before);ctx.deleteDatabase(db);}
    }
}
