package ru.miro.probe;

import android.content.Context;
import org.json.JSONObject;
import java.util.TimeZone;
import static ru.miro.probe.Shift.Action.*;

final class WireTests{
    static void run(Context ctx)throws Exception{
        String db="isolated-wire.db";
        ctx.deleteDatabase(db);
        TimeZone old=TimeZone.getDefault();
        TimeZone.setDefault(TimeZone.getTimeZone("Europe/Moscow"));
        try(LocalJournal j=new LocalJournal(ctx,db)){
            DriverTests.check(Controller.fiscalStamp("2026-12-16T18:33:00.000Z").equals("2026-12-16T18:33:00+03:00"));
            DriverTests.check(Controller.fiscalStamp("2026-12-31T23:59:00.000Z").equals("2026-12-31T23:59:00+03:00"));
            DriverTests fake=new DriverTests();
            String fn=fake.FNGetNumber(null),rn=fake.GetRegNum(null);
            Driver driver=new Driver(fake,"Тестовый кассир","000000000000",fn,rn);
            Exchange api=new Exchange("http://127.0.0.1:17861/webhooks/mspos",new String(new char[64]).replace('\0','1'),true);
            ShiftLease lease=new ShiftLease(j);
            lease.acquire(fn,117,false,true,true);
            try(Controller first=new Controller(ctx,driver,api,fn,rn,j)){
                first.tick();
                DriverTests.check(driver.open() && fake.document==118);
                first.tick();
                DriverTests.check(fake.document==119 && j.get("task")!=null);
            }
            try(Controller restarted=new Controller(ctx,driver,api,fn,rn,j)){
                fake.confirmed=true;
                String retry=j.get("task");
                JSONObject legacy=new JSONObject(retry);
                legacy.remove("clock");
                java.text.SimpleDateFormat oldClock=new java.text.SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss'+03:00'",java.util.Locale.US);
                oldClock.setTimeZone(TimeZone.getTimeZone("Europe/Moscow"));
                java.text.SimpleDateFormat utc=new java.text.SimpleDateFormat("yyyy-MM-dd'T'HH:mm:ss.SSS'Z'",java.util.Locale.US);
                utc.setTimeZone(TimeZone.getTimeZone("UTC"));
                JSONObject proof=legacy.getJSONObject("proof");
                proof.put("timestamp",oldClock.format(utc.parse(fake.FDI_GetDate())));
                long sign=proof.getLong("fp");
                proof.put("fp",sign+1);
                j.put("task",legacy.toString());
                try{restarted.tick();throw new AssertionError("invalid signature accepted");}
                catch(IllegalStateException expected){DriverTests.check(fake.document==119);}
                proof.put("fp",sign);
                j.put("task",legacy.toString());
                restarted.tick();
                DriverTests.check(j.get("task")==null);
                j.put("task",retry);
                restarted.tick();
                DriverTests.check(j.get("task")==null);
            }
            DriverTests.check(driver.last()==119 && fake.emails==1);
            try(Controller refund=new Controller(ctx,driver,api,fn,rn,j)){
                refund.tick();
                DriverTests.check(driver.last()==120 && fake.emails==1 && j.get("task")==null);
                refund.tick();
                DriverTests.check(driver.last()==120);
            }
        }finally{TimeZone.setDefault(old);ctx.deleteDatabase(db);}
    }
}
