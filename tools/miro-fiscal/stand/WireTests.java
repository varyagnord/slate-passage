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
