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
    public void OpenRec(int v,IExceptionCallback cb){check(day==1 && v==(document==119?3:1));emails=lines=method=0;type=0;}
    public void SetTagAttribute(int t,String v,IExceptionCallback cb){
        check(type==0);
        if(t==1125)check(v.equals("1"));
        else if(t==1187)check(v.equals("miropencart.ru"));
        else if(t==1212)check(v.equals("9"));
        else if(t==1214)check(v.equals("4"));
        else throw new AssertionError();
        method++;
    }
    public void PrintRecItem(String qty,String price,String label,String sku,IExceptionCallback cb){
        check(qty.equals("1") && price.equals("10.00") && label.contains("Schema.org"));lines++;
    }
    public void SendClientAddress(String email,IExceptionCallback cb){check(email.equals("test@example.invalid"));emails++;}
    public String GetRecTotal(IExceptionCallback cb){return "10.00";}
    public void CloseRec(IExceptionCallback cb){check(type==0 && emails==1 && prints==1 && lines==1 && method==4);prints=0;type=3;document++;}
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
            check(SharedTerminal.cycle(driver,j,fn,Shift.ROTATE,null,false)==CLOSE);
            check(fake.document==120);
            ManualReturn handoff=new ManualReturn();
            fake.day=1;fake.type=2;fake.document=121;
            check(!handoff.resume(driver,j,fn,0));
            check(!handoff.resume(driver,j,fn,60000));
            fake.day=0;fake.type=5;fake.document=122;fake.confirmed=false;
            check(!handoff.resume(driver,j,fn,70000));
            check(!handoff.resume(driver,j,fn,100000));
            fake.confirmed=true;
            j.put("task","unresolved");
            check(!handoff.resume(driver,j,fn,140000));
            j.put("task",null);
            check(!handoff.resume(driver,j,fn,150000));
            check(!handoff.resume(driver,j,fn,179999));
            check(handoff.resume(driver,j,fn,180000));
            check(new ShiftLease(j).owns(fn,122,false));
            check(fake.document==122 && fake.day==0);
            fake.document=123;fake.type=3;
            check(!handoff.resume(driver,j,fn,200000));
            check(!handoff.resume(driver,j,fn,250000));
            check(new ShiftLease(j).owns(fn,122,false));
        }finally{TimeZone.setDefault(before);ctx.deleteDatabase(db);}
    }
}
