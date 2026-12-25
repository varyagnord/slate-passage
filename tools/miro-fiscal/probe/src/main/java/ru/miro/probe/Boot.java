package ru.miro.probe;
import android.content.*;
public final class Boot extends BroadcastReceiver {
    public void onReceive(Context c,Intent intent){
        if((Intent.ACTION_BOOT_COMPLETED.equals(intent.getAction()) || Intent.ACTION_MY_PACKAGE_REPLACED.equals(intent.getAction())) && TerminalService.prefs(c).contains("pair"))
            TerminalService.start(c);
    }
}
