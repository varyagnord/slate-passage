package ru.miro.probe;

import java.util.*;
import static ru.miro.probe.Shift.Action.*;

final class EngineTests implements ReceiptEngine.Port,ReceiptEngine.Store {
    long fd=117;
    int type=5,fail=0;
    int rec;
    int payment,subject,methodCode;
    boolean opened,busy,review,broken;
    String pending;
    final Set<String> seen=new HashSet<>();
    final List<String> calls=new ArrayList<>();
    static void check(boolean ok){if(!ok)throw new AssertionError();}
    public void invoke(String method,Object... args) throws Exception {
        calls.add(method);
        if(method.equals("PrintRecItemPay"))payment=(int)args[0];
        if(method.equals("SetTagAttribute") && (int)args[0]==1212)subject=Integer.parseInt(args[1].toString());
        if(method.equals("SetTagAttribute") && (int)args[0]==1214)methodCode=Integer.parseInt(args[1].toString());
        if(method.equals("OpenRec")){busy=true;rec=(int)args[0];}
        if(method.equals("CloseRec")){busy=false;fd++;type=rec>=21?31:3;}
        if(fail==calls.size())throw new java.io.IOException();
    }
    public void change(boolean open) throws Exception {
        opened=open;fd++;type=open?2:5;
        invoke(open?"OpenDay":"CloseDay");
    }
    public boolean reserve(String op,long last){
        if(!seen.add(op))return false;
        review=true;return true;
    }
    public void complete(String op,long number,long sign){
        check(review && seen.contains(op) && number==fd && sign==1234);review=false;
    }
    public boolean unresolved(){return review;}
    public String pending(){return pending;}
    public void save(String value){pending=value;}
    String expected="10.00";
    public String total(){return broken?"9.99":expected;}
    public boolean ready(){return true;}
    public boolean open(){return opened;}
    public long last(){return fd;}
    public boolean idle(){return !busy;}
    public int documentType(){return type;}
    public long sign(){return 1234;}
    Shift.Action tick(long age, ReceiptEngine.Job job,boolean paper)throws Exception{
        return ReceiptEngine.tick(this,this,true,age,job,paper);
    }
    static void amounts()throws Exception{
        String title="Право использования модуля «Визитка магазина в Schema.org»";
        String email="test@example.invalid";
        new ReceiptEngine.Job("mspos","sale20",false,2000,title,email);
        new ReceiptEngine.Job("mspos","refund20",true,2000,title,email);
        String label="Право использования модуля «Т-Банк Эквайринг»";
        for(boolean refund:new boolean[]{false,true}){
            EngineTests catalog=new EngineTests();
            catalog.opened=true;
            catalog.expected="900.00";
            check(catalog.tick(0,new ReceiptEngine.Job("mspos","catalog",refund,90000,label,email),false)==ACCEPT);
        }
        ReceiptEngine.Supplier agent=new ReceiptEngine.Supplier("ООО Тест","7707083893","+79990000001");
        ReceiptEngine.Line[] lines={new ReceiptEngine.Line(501,title,agent),new ReceiptEngine.Line(499,label,null)};
        for(boolean refund:new boolean[]{false,true}){
            EngineTests c=new EngineTests();c.opened=true;
            ReceiptEngine.Correction plan=new ReceiptEngine.Correction(refund,"2025-02-28T19:12:03.000Z","32","12345");
            ReceiptEngine.Job correction=new ReceiptEngine.Job("mspos","correction",refund,1000,email,lines,plan);
            check(c.tick(0,correction,false)==ACCEPT && c.rec==(refund?23:21));
            check(c.calls.indexOf("AddCorrectionRecItem1_1")>c.calls.lastIndexOf("PrintRecItem"));
            check(c.calls.indexOf("AddCorrectionRecItem1_1")<c.calls.indexOf("PrintRecTotal"));
            check(c.tick(0,correction,false)==REVIEW);
        }
        try{new ReceiptEngine.Correction(false,"2025-02-30T00:00:00.000Z","32","1234");throw new AssertionError();}
        catch(IllegalArgumentException expected){}
        try{new ReceiptEngine.Job("mspos","mixed",false,999,email,lines);throw new AssertionError();}
        catch(IllegalArgumentException expected){}
        for(boolean refund:new boolean[]{false,true}){
            EngineTests mixed=new EngineTests();
            mixed.opened=true;
            ReceiptEngine.Job cart=new ReceiptEngine.Job("mspos","mixed",refund,1000,email,lines);
            check(mixed.tick(0,cart,false)==ACCEPT);
            check(java.util.Collections.frequency(mixed.calls,"PrintRecItem")==2);
            check(java.util.Collections.frequency(mixed.calls,"SetSTLVTagAttribute")==1);
            check(java.util.Collections.frequency(mixed.calls,"PrintRecItemPay")==1);
            check(java.util.Collections.frequency(mixed.calls,"CloseRec")==1);
            check(mixed.tick(0,cart,false)==REVIEW);
        }
        ReceiptEngine.Supplier author=new ReceiptEngine.Supplier("Автор Тест","500100732259","+79990000002");
        ReceiptEngine.Line license=new ReceiptEngine.Line(250,title,author);
        for(boolean refund:new boolean[]{false,true}){
            EngineTests mixed=new EngineTests();
            mixed.opened=true;
            mixed.expected=refund?"2.50":"10.00";
            ReceiptEngine.Line[] selected=refund?new ReceiptEngine.Line[]{license}:
                new ReceiptEngine.Line[]{new ReceiptEngine.Line(500,label,null),license,new ReceiptEngine.Line(250,title,agent)};
            ReceiptEngine.Job cart=new ReceiptEngine.Job("mspos","mixedNpd",refund,refund?250:1000,email,selected);
            check(mixed.tick(0,cart,false)==ACCEPT);
            check(Collections.frequency(mixed.calls,"PrintRecItem")==selected.length);
            check(Collections.frequency(mixed.calls,"SetSTLVTagAttribute")== (refund?1:2));
            check(Collections.frequency(mixed.calls,"CloseRec")==1);
            check(mixed.tick(0,cart,false)==REVIEW);
        }
        for(String bad:new String[]{"",label+" x","Право использования модуля « »",label.replace("Банк","\n")}){
            try{new ReceiptEngine.Job("mspos","bad",false,90000,bad,email);throw new AssertionError();}
            catch(IllegalArgumentException expected){}
        }
        for (long bad:new long[]{0,-1,100000001}) {
            try{new ReceiptEngine.Job("mspos","bad",false,bad,title,email);throw new AssertionError();}
            catch(IllegalArgumentException expected){}
        }
        ReceiptEngine.Job job=new ReceiptEngine.Job("mspos","sale",false,1000,title,email);
        EngineTests twenty=new EngineTests();
        twenty.expected="20.00";twenty.opened=true;
        ReceiptEngine.Job sale=new ReceiptEngine.Job("mspos","sale20",false,2000,title,email);
        check(twenty.tick(0,sale,false)==ACCEPT);
        check(twenty.tick(0,sale,false)==REVIEW);
        check(twenty.tick(0,new ReceiptEngine.Job("mspos","refund20",true,2000,title,email),false)==ACCEPT);
        twenty.expected="10.00";
        check(twenty.tick(0,job,false)==ACCEPT);
        check(twenty.tick(0,new ReceiptEngine.Job("mspos","refund10",true,1000,title,email),false)==ACCEPT);
    }
    static void run(android.content.Context ctx)throws Exception{
        amounts();
        String title="Право использования модуля «Визитка магазина в Schema.org»";
        String email="test@example.invalid";
        ReceiptEngine.Job job=new ReceiptEngine.Job("mspos","sale",false,1000,title,email);
        String db="isolated-tests.db",storage="0000000000000001";
        ctx.deleteDatabase(db);
        EngineTests shared=new EngineTests();
        try(LocalJournal j=new LocalJournal(ctx,db)){
            ShiftLease l=new ShiftLease(j);
            check(SharedTerminal.cycle(shared,j,storage,0,job,false)==REVIEW);
            try{l.acquire(storage,117,true,true,true);throw new AssertionError();}
            catch(IllegalStateException expected){}
            l.acquire(storage,117,false,true,true);
            check(SharedTerminal.cycle(shared,j,storage,0,job,false)==OPEN);
            check(SharedTerminal.cycle(shared,j,storage,0,job,false)==ACCEPT);
        }
        try(LocalJournal j=new LocalJournal(ctx,db)){
            check(SharedTerminal.cycle(shared,j,storage,0,job,false)==REVIEW);
            check(SharedTerminal.cycle(shared,j,"0000000000000002",Shift.ROTATE,null,false)==REVIEW);
            shared.fd++; // a repair receipt from 1C
            check(SharedTerminal.cycle(shared,j,storage,Shift.ROTATE,null,false)==REVIEW);
            check(shared.opened && shared.fd==120);
            check(j.reserve("pending",120));
        }
        try(LocalJournal j=new LocalJournal(ctx,db)){
            check(j.unresolved() && !j.reserve("other",120));
        }
        ctx.deleteDatabase(db);
        try{new ReceiptEngine.Job("cloud_checks","sale",false,1000,title,email);throw new AssertionError();}
        catch(IllegalArgumentException expected){}
        EngineTests e=new EngineTests();
        check(e.tick(0,null,false)==WAIT && e.fd==117);
        check(e.tick(0,job,false)==OPEN && e.fd==118);
        check(e.tick(0,job,false)==ACCEPT && e.fd==119);
        check(e.tick(0,job,false)==REVIEW && e.fd==119);
        check(e.tick(Shift.ROTATE-1,null,false)==WAIT);
        check(e.tick(Shift.ROTATE,null,false)==CLOSE && e.fd==120);
        check(e.tick(0,null,false)==WAIT);
        check(e.tick(0,job,true)==OPEN);
        check(e.tick(0,new ReceiptEngine.Job("mspos","refund",true,1000,title,email),true)==ACCEPT);
        check(java.util.Collections.frequency(e.calls,"SendClientAddress")==2);
        check(java.util.Collections.frequency(e.calls,"ForcePrintForm")==1);
        check(e.calls.indexOf("ForcePrintForm")<e.calls.indexOf("OpenRec"));
        check(Shift.decide(false,false,0,true,false,true,false)==REVIEW);
        check(Shift.decide(true,true,-1,true,false,true,false)==REVIEW);
        check(Shift.decide(true,true,86400000L,true,true,true,false)==REVIEW);
        for(int i=1;i<=13;i++){
            e=new EngineTests();e.opened=true;e.fail=i;
            try{e.tick(0,job,false);throw new AssertionError();}catch(java.io.IOException expected){}
            check(e.tick(0,job,false)==REVIEW && e.calls.size()==i);
        }
        e=new EngineTests();e.fail=1;
        try{e.tick(0,job,false);throw new AssertionError();}catch(java.io.IOException expected){}
        check(e.tick(0,job,false)==WAIT && e.fd==118 && e.pending==null);
        e.broken=true;
        check(e.tick(0,job,false)==REVIEW && !e.calls.contains("CloseRec"));
    }
}
