package ru.miro.probe;

import android.app.*;
import android.content.*;
import android.os.*;
import android.util.Base64;
import java.util.concurrent.*;
import java.io.*;
import java.security.KeyStore;
import java.security.GeneralSecurityException;
import java.security.cert.CertificateFactory;
import javax.net.ssl.*;
import com.multisoft.drivers.fiscalcore.IFiscalCore;

/** Only one worker may enter the driver. Identity and ownership are independent. */
public final class TerminalService extends Service implements ServiceConnection {
    static SharedPreferences prefs(Context c){return c.getSharedPreferences("terminal",MODE_PRIVATE);}
    static void start(Context c){
        Intent i=new Intent(c,TerminalService.class);
        if(Build.VERSION.SDK_INT>=26)c.startForegroundService(i);else c.startService(i);
    }
    private final ScheduledExecutorService worker=Executors.newSingleThreadScheduledExecutor();
    private volatile IFiscalCore api;
    private volatile boolean bound;
    private LocalJournal journal;
    private final ManualReturn manual=new ManualReturn();
    private Exchange exchange;
    private String[] pair;
    private volatile String status="Подключение";
    private volatile String identity="";
    private volatile String pub="";
    private volatile boolean done;
    @Override public IBinder onBind(Intent intent){return null;}
    @Override public void onServiceConnected(ComponentName n,IBinder b){api=IFiscalCore.Stub.asInterface(b);}
    @Override public void onServiceDisconnected(ComponentName n){api=null;}
    private void connect()throws Exception{
        FiscalReader.verifyDriver(this);
        String pkg=FiscalReader.PKG;
        bound=bindService(new Intent(pkg+".IFiscalCore").setClassName(pkg,"com.multisoft.fiscalcore"),this,BIND_AUTO_CREATE);
    }
    @Override public void onCreate(){
        super.onCreate();
        if(Build.VERSION.SDK_INT>=26)getSystemService(NotificationManager.class).createNotificationChannel(
            new NotificationChannel("kkt","Касса",NotificationManager.IMPORTANCE_LOW));
        notifyState("Проверка соединения");
        worker.scheduleWithFixedDelay(this::runOnce,0,10,TimeUnit.SECONDS);
    }
    @Override public int onStartCommand(Intent i,int flags,int startId){
        worker.execute(this::runOnce);
        return START_STICKY;
    }
    private void notifyState(String text){
        status=text;
        prefs(this).edit().putString("status",text).putLong("updated",System.currentTimeMillis()).apply();
        Notification.Builder b=Build.VERSION.SDK_INT>=26?new Notification.Builder(this,"kkt"):new Notification.Builder(this);
        PendingIntent pi=PendingIntent.getActivity(this,0,new Intent(this,Dashboard.class),PendingIntent.FLAG_IMMUTABLE);
        startForeground(11,b.setSmallIcon(R.drawable.terminal).setOngoing(true).setContentTitle("Мир OpenCart")
            .setContentText(text).setContentIntent(pi).build());
    }
    private SSLSocketFactory tls()throws Exception{
        // Android 6 lacks modern ISRG roots. Keep normal certificate and host checks.
        KeyStore ks=KeyStore.getInstance(KeyStore.getDefaultType());ks.load(null,null);
        int n=0;
        try(InputStream roots=getResources().openRawResource(R.raw.isrg)){
            for(java.security.cert.Certificate cert:CertificateFactory.getInstance("X.509").generateCertificates(roots))
                ks.setCertificateEntry("isrg"+(++n),cert);
        }
        if(n!=2)throw new GeneralSecurityException();
        TrustManagerFactory tm=TrustManagerFactory.getInstance(TrustManagerFactory.getDefaultAlgorithm());
        tm.init(ks);SSLContext ssl=SSLContext.getInstance("TLSv1.2");ssl.init(null,tm.getTrustManagers(),null);
        return ssl.getSocketFactory();
    }
    private void runOnce(){
        if(done)return;
        try{cycle();}
        catch(Exception e){
            manual.reset();
            if(!done)notifyState("Проверьте связь · "+e.getClass().getSimpleName());
        }
    }
    private void cycle()throws Exception{
        if(!bound)connect();
        IFiscalCore a=api;
        if(a==null || !a.IsReady()){notifyState("Ожидание FiscalCore");return;}
        if(!"1.39.195".equals(a.GetAidlVersion()))throw new SecurityException();
        FiscalReader.Errors err=new FiscalReader.Errors();
        String fn=a.FNGetNumber(err).trim(),rn=a.GetRegNum(err).trim();
        if(!"2900000310".equals(a.GetTaxId(err).trim()) || err.error!=null
            || !fn.matches("[0-9]{16}") || !rn.matches("[0-9]{16}"))throw new SecurityException();
        SharedPreferences p=prefs(this);
        if(!p.contains("pair")){
            pub=Base64.encodeToString(Vault.publicKey().getEncoded(),Base64.NO_WRAP);
            identity=fn+":"+rn;notifyState("Ожидание привязки к магазину");return;
        }
        identity="";
        if(exchange==null){
            pair=Vault.decrypt(p.getString("pair","")).split(":");
            Exchange e=new Exchange("https://miropencart.ru/webhooks/mspos",pair[0],false);
            e.sockets=tls();exchange=e;
        }
        if(!pair[1].equals(fn) || !pair[2].equals(rn))throw new SecurityException();
        if(journal==null)journal=new LocalJournal(this,"terminal-v1.db");
        int shift=a.GetDayState(err),zone=a.GetTimeZone(err),queue=a.OFDGetQueuedMessagesCount(err);
        if(err.error!=null || shift<0 || shift>1 || queue<0)throw new IllegalStateException();
        if(p.contains("report") && !p.getBoolean("auto",false)){
            String expected=Vault.decrypt(p.getString("report","")).substring(7);
            if(!p.edit().remove("report").remove("candidate").putString("import","unverified").commit())return;
            String name=ClosingReport.read(a,expected);
            if(name!=null){
                String sealed=Vault.seal(name,expected);
                if((name+"|"+expected).equals(Vault.decrypt(sealed)))
                    p.edit().putString("candidate",sealed).putString("import","review").commit();
            }
        }
        if(!p.getBoolean("auto",false) || !p.contains("cashier")){
            exchange.heartbeat(fn,rn,shift==1,queue,false,false,journal.unresolved(),zone);
            notifyState("Магазин на связи · ручной режим 1С");return;
        }
        String[] user=Vault.decrypt(p.getString("cashier","")).split("[|]");
        Driver driver=new Driver(a,user[0],user[1],fn,rn,PrintPolicy.reports(this));
        if(p.getBoolean("handover",false) && !p.getBoolean("stop",false)){
            if(!driver.ready() || !driver.idle() || driver.open() || journal.unresolved()
                || journal.pending()!=null || journal.get("task")!=null)throw new IllegalStateException();
            if(!p.edit().remove("handover").commit())throw new IllegalStateException();
            new ShiftLease(journal).acquire(fn,driver.last(),false,true,true);
        }
        ShiftLease lease=new ShiftLease(journal);
        if(p.getBoolean("stop",false)){
            exchange.heartbeat(fn,rn,shift==1,queue,false,false,journal.unresolved(),zone);
            if(journal.get("task")!=null || (driver.open() && lease.owns(fn,driver.last(),true))){
                try(Controller drain=new Controller(this,driver,exchange,fn,rn,journal)){drain.drain();}
            }
            if(driver.open() || journal.unresolved() || journal.pending()!=null || journal.get("task")!=null
                || !driver.idle() || queue!=0) {notifyState("Передача остановлена · нужна сверка");return;}
            lease.release(true,true);
            p.edit().putBoolean("auto",false).remove("stop").remove("handover").apply();
            notifyState("Управление возвращено в 1С");return;
        }
        if(!lease.owns(fn,driver.last(),driver.open()) && journal.get("task")==null &&
            journal.pending()==null && !journal.unresolved()){
            if(!manual.resume(driver,journal,fn,SystemClock.elapsedRealtime())){
                exchange.heartbeat(fn,rn,shift==1,queue,false,false,false,zone);
                notifyState(shift==1?"Смена 1С · сайт ждёт закрытия":"Проверка закрытия смены и ОФД");
                return;
            }
        }else manual.reset();
        try(Controller c=new Controller(this,driver,exchange,fn,rn,journal)){
            c.tick();
            if(journal.unresolved() || journal.pending()!=null || !lease.owns(fn,driver.last(),driver.open()))
                notifyState("Приостановлено · нужна сверка");
            else notifyState(c.serverReady?"Автоматический режим · касса на связи":
                (journal.get("task")!=null?"Обработка задания":"Автоматизация ожидает допуска сайта"));
        }
    }
    @Override protected void dump(FileDescriptor fd,PrintWriter out,String[] args){
        out.println("Miro status "+status);
        out.println("Report "+prefs(this).getString("import","pending"));
        out.println("Archive "+ClosingReport.status);
        if(args.length>0 && "report".equals(args[args.length-1]) && prefs(this).contains("pair")){
            try{out.println("Report key "+Base64.encodeToString(Vault.publicKey().getEncoded(),Base64.NO_WRAP));}
            catch(Exception e){out.println("Unavailable");}
        }
        if(!prefs(this).contains("pair") && args.length>0 && "enroll".equals(args[args.length-1]) && !identity.isEmpty())
            out.println("Miro enroll "+pub+":"+identity);
    }
    @Override public void onDestroy(){
        done=true;worker.shutdownNow();
        if(bound)unbindService(this);
        super.onDestroy();
    }
}
