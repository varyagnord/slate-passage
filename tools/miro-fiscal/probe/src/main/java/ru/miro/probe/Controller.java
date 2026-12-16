package ru.miro.probe;

import android.content.Context;
import java.text.SimpleDateFormat;
import java.util.*;
import java.util.concurrent.*;
import org.json.JSONObject;

/** Single-worker loop. All network failures leave the durable proof or the review marker intact. */
final class Controller implements AutoCloseable {
    private final Driver driver;
    boolean serverReady;
    private final Exchange api;
    private final String fn,rn;
    private final Context context;
    private final LocalJournal journal;
    private final ScheduledExecutorService executor=Executors.newSingleThreadScheduledExecutor();
    Controller(Context ctx,Driver driver,Exchange api,String fn,String rn,LocalJournal journal){
        this.context=ctx;this.driver=driver;this.api=api;this.fn=fn;this.rn=rn;this.journal=journal;
    }
    private static Date utc(String value)throws Exception{
        SimpleDateFormat parser=new SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'",Locale.ROOT);
        parser.setTimeZone(TimeZone.getTimeZone("UTC"));
        parser.setLenient(false);
        Date d=parser.parse(value);
        if(!parser.format(d).equals(value))throw new IllegalArgumentException();
        return d;
    }
    // FiscalCore 1.39.195 uses UTC for GetDayOpenDateTime, but returns
    // fiscal archive wall time with a literal Z for FDI_GetDate (zone 2).
    static String fiscalStamp(String raw)throws Exception{
        utc(raw); // Strict shape and calendar validation only. Keep the FN clock fields.
        return raw.substring(0,19)+"+03:00";
    }
    private void reportSaved(String id,JSONObject task)throws Exception{
        JSONObject proof=task.getJSONObject("proof");
        if(!task.has("clock")){
            // 0.9 stored a second Moscow offset. Re-read the same signed document.
            // Never reopen a receipt, replace its identifiers, or use the retry time.
            long[] saved=journal.proof(id);
            if(saved==null || saved[0]!=proof.getInt("fd") || saved[1]!=proof.getLong("fp")
                    || !fn.equals(proof.getString("fn")) || !rn.equals(proof.getString("registration"))
                    || driver.zone()!=2 || !driver.idle())throw new IllegalStateException();
            String raw=driver.issued((int)saved[0],saved[1]);
            SimpleDateFormat legacy=new SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss'+03:00'",Locale.US);
            legacy.setTimeZone(TimeZone.getTimeZone("Europe/Moscow"));
            String stamp=fiscalStamp(raw);
            String prior=proof.getString("timestamp");
            if(!prior.equals(stamp) && !prior.equals(legacy.format(utc(raw))))throw new IllegalStateException();
            proof.put("timestamp",stamp);
            task.put("clock","fn-msk");
            journal.put("task",task.toString());
        }
        if(!"fn-msk".equals(task.getString("clock")))throw new IllegalStateException();
        report(id,proof);
    }
    private long age()throws Exception{
        return driver.open()?System.currentTimeMillis()-utc(driver.opening()).getTime():0;
    }
    private boolean owns()throws Exception{
        return journal.pending()==null && !journal.unresolved() && driver.idle()
            && new ShiftLease(journal).owns(fn,driver.last(),driver.open());
    }
    private void report(String id,JSONObject proof)throws Exception{
        boolean confirmed=driver.confirmed(proof.getInt("fd"),proof.getLong("fp"));
        api.confirm(id,proof,confirmed);
        if(confirmed)journal.put("task",null);
    }
    synchronized void tick()throws Exception{step(true);}
    synchronized void drain()throws Exception{step(false);}
    private void step(boolean acceptNew)throws Exception{
        // Idle rotation must not depend on the buyer portal or an SMTP acknowledgement.
        if(owns() && driver.open() && age()>=Shift.ROTATE){
            SharedTerminal.cycle(driver,journal,fn,age(),null,false);
            return;
        }
        String raw=journal.get("task");
        if(raw!=null){
            JSONObject task=new JSONObject(raw);
            String id=task.getString("id");
            if(task.has("proof")){
                reportSaved(id,task);
                return;
            }
        }
        boolean owned=owns();
        if(raw==null){
            if(!acceptNew)return;
            serverReady=api.heartbeat(fn,rn,driver.open(),driver.queued(),owned,driver.ready() && age()>=0,
                    journal.unresolved(),driver.zone());
            if(!serverReady)return;
            if(!owned || !driver.ready() || age()<0)return;
            JSONObject job=api.pull();
            if(job==null)return;
            raw=job.toString();
            journal.put("task",raw);
        }
        JSONObject task=new JSONObject(raw);
        ReceiptEngine.Job job=Exchange.decode(task);
        long[] evidence=journal.proof(job.operation);
        if(evidence==null){
            if(!owns() || !driver.ready())return;
            Shift.Action result=SharedTerminal.cycle(driver,journal,fn,age(),job,PrintPolicy.paper(context));
            if(result!=Shift.Action.ACCEPT)return;
            evidence=journal.proof(job.operation);
        }
        if(evidence==null)throw new IllegalStateException();
        if(driver.zone()!=2)throw new IllegalStateException();
        JSONObject proof=new JSONObject().put("fn",fn).put("registration",rn).put("amount",job.amount)
            .put("fd",evidence[0]).put("fp",evidence[1]).put("kind",job.refund?"IncomeReturn":"Income")
            .put("timestamp",fiscalStamp(driver.issued((int)evidence[0],evidence[1])));
        journal.put("task",new JSONObject().put("id",job.operation).put("proof",proof).put("clock","fn-msk").toString());
        report(job.operation,proof);
    }
    interface Status {void update(boolean healthy);}
    private ScheduledFuture<?> timer;
    synchronized void start(Status status){
        if(timer!=null)throw new IllegalStateException();
        timer=executor.scheduleWithFixedDelay(()->{
            boolean ok=false;
            try{tick();ok=owns();}catch(Exception failure){/* review, never blindly issue again */}
            status.update(ok);
        },0,5,TimeUnit.SECONDS);
    }
    public synchronized void close(){executor.shutdownNow();}
}
