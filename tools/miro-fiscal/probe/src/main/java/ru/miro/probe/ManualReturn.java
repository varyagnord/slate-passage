package ru.miro.probe;

/** Recover only at a new, independently confirmed shift boundary. Never adopt an open shift. */
final class ManualReturn {
    private long observed=-1,since;
    private static final long QUIET=30000;
    void reset(){observed=-1;}
    boolean resume(Driver driver,LocalJournal journal,String fn,long now)throws Exception{
        long last=driver.last();
        String previous=journal.read();
        if(previous==null || !previous.matches(fn+"/[1-9][0-9]*/(open|closed)") ||
            Long.parseLong(previous.split("/")[1])>=last || journal.pending()!=null ||
            journal.unresolved() || journal.get("task")!=null || !driver.idle() ||
            driver.open() || !driver.ready()){
            reset();return false;
        }
        if(observed!=last || now<since){observed=last;since=now;return false;}
        if(now-since<QUIET)return false;
        reset();
        if(!driver.confirmedClose(last) || !driver.ready() || !driver.idle() ||
            driver.open() || driver.last()!=last || !previous.equals(journal.read()))return false;
        journal.write(fn+"/"+last+"/closed");
        return true;
    }
}
