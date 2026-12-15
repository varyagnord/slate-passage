package ru.miro.probe;
import android.content.*;
public final class Pairing extends BroadcastReceiver {
    @Override public void onReceive(Context ctx,Intent i){
        String box=i.getStringExtra("envelope");
        if(box==null || box.length()!=344)return;
        try{
            SharedPreferences p=TerminalService.prefs(ctx);

            String value=Vault.decrypt(box);
            if(p.contains("pair")){
                if(!p.getBoolean("auto",false) && value.matches("report:[0-9]{12}")
                        && Dashboard.validInn(value.substring(7)) && p.edit().putString("report",box).commit()){
                    TerminalService.start(ctx);setResultCode(2);
                }
                return;
            }
            if(!value.matches("[0-9a-f]{64}:[0-9]{16}:[0-9]{16}"))return;
            if(p.edit().putString("pair",box).commit()){
                TerminalService.start(ctx);setResultCode(1);
            }
        }catch(Exception e){setResultCode(0);}
    }
}
