package ru.miro.probe;
import android.app.Instrumentation;
import android.os.Bundle;

public final class ReadOnly extends Instrumentation {
    public void onCreate(Bundle args) { start(); }
    public void onStart() {
        Bundle report=new FiscalReader().read(getContext());
        for(String key:new String[]{"address","place","company","tag1009","tag1048","tag1187"})
            report.remove(key);
        finish(report.containsKey("check")?-1:0,report);
    }
}
