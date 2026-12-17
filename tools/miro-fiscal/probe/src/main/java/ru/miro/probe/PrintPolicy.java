package ru.miro.probe;

import android.content.Context;

final class PrintPolicy {
    private static final String KEY="paperCopy";
    static boolean reports(Context c){ return c.getSharedPreferences("receipt",0).getBoolean("reportPaper",false); }
    static void setReports(Context c,boolean on){ c.getSharedPreferences("receipt",0).edit().putBoolean("reportPaper",on).apply(); }
    static boolean paper(Context context) {
        return context.getSharedPreferences("receipt",0).getBoolean(KEY,false);
    }
    static void set(Context context,boolean paper) {
        context.getSharedPreferences("receipt",0).edit().putBoolean(KEY,paper).apply();
    }
}
