package ru.miro.probe;

import android.content.Context;
import android.database.sqlite.SQLiteDatabase;
import android.database.sqlite.SQLiteOpenHelper;
import android.database.Cursor;

/** Private reconciliation journal, never log payloads. The register is shared with the repair shop. */
final class LocalJournal extends SQLiteOpenHelper implements ReceiptEngine.Store,ShiftLease.State {
    LocalJournal(Context c,String name){super(c,name,null,1);}
    @Override public void onConfigure(SQLiteDatabase db){db.execSQL("PRAGMA synchronous=FULL");}
    @Override public void onCreate(SQLiteDatabase db){
        db.execSQL("CREATE TABLE state(k TEXT PRIMARY KEY NOT NULL, v TEXT NOT NULL)");
        db.execSQL("CREATE TABLE receipts(op TEXT PRIMARY KEY NOT NULL, previous INTEGER NOT NULL, slot INTEGER NOT NULL DEFAULT 1 CHECK(slot=1), fd INTEGER UNIQUE, fp INTEGER, CHECK((fd IS NULL AND fp IS NULL) OR (fd=previous+1 AND fp>0)))");
        db.execSQL("CREATE UNIQUE INDEX one_armed ON receipts(slot) WHERE fd IS NULL");
    }
    @Override public void onUpgrade(SQLiteDatabase db,int before,int after){throw new IllegalStateException();}
    String get(String k){
        try(Cursor c=getReadableDatabase().rawQuery("SELECT v FROM state WHERE k=?",new String[]{k})){
            return c.moveToFirst()?c.getString(0):null;
        }
    }
    void put(String k,String value){
        if(value==null)getWritableDatabase().delete("state","k=?",new String[]{k});
        else getWritableDatabase().execSQL("INSERT OR REPLACE INTO state(k,v) VALUES(?,?)",new Object[]{k,value});
    }
    public String read(){return get("lease");}
    public void write(String v){put("lease",v);}
    public String pending(){return get("shift");}
    public void save(String v){put("shift",v);}
    public boolean unresolved(){
        try(Cursor c=getReadableDatabase().rawQuery("SELECT 1 FROM receipts WHERE fd IS NULL LIMIT 1",null)){
            return c.moveToFirst();
        }
    }
    long[] proof(String operation){
        try(Cursor c=getReadableDatabase().rawQuery("SELECT fd,fp FROM receipts WHERE op=? AND fd IS NOT NULL",new String[]{operation})){
            return c.moveToFirst()?new long[]{c.getLong(0),c.getLong(1)}:null;
        }
    }
    public boolean reserve(String op,long before){
        android.content.ContentValues values=new android.content.ContentValues();
        values.put("op",op);values.put("previous",before);
        try{return getWritableDatabase().insertOrThrow("receipts",null,values)>0;}
        catch(android.database.sqlite.SQLiteConstraintException conflict){return false;}
    }
    public void complete(String op,long fd,long sign){
        android.content.ContentValues values=new android.content.ContentValues();
        values.put("fd",fd);values.put("fp",sign);
        if(getWritableDatabase().update("receipts",values,"op=? AND fd IS NULL",new String[]{op})!=1)
            throw new IllegalStateException();
    }
}
