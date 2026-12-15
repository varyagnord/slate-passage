package ru.miro.probe;

/** All time arguments are UTC milliseconds. A change must be proven by a new FD. */
final class Shift {
    static final long ROTATE=23*3600000L;
    enum Action { REVIEW, OPEN, CLOSE, WAIT, ACCEPT }
    static Action decide(boolean exclusive, boolean shiftOpen, long elapsed, boolean pending,
                         boolean busy, boolean healthy, boolean uncertain) {
        if(!exclusive || uncertain || busy || (shiftOpen && elapsed<0)) return Action.REVIEW;
        if(shiftOpen && elapsed>=ROTATE) return Action.CLOSE;
        if(!pending) return Action.WAIT;
        if(!healthy) return Action.REVIEW;
        return shiftOpen?Action.ACCEPT:Action.OPEN;
    }

    interface Core {
        long last() throws Exception;
        boolean open() throws Exception;
        boolean idle() throws Exception;
        int documentType() throws Exception;
        void change(boolean open) throws Exception;
    }
    interface Journal {
        // The implementation must persist the pending change before allowing I/O.
        String pending();
        void save(String value);
    }
    static synchronized boolean change(Action action, Core core, Journal journal) throws Exception {
        if(action!=Action.OPEN && action!=Action.CLOSE) throw new IllegalArgumentException();
        boolean opening=action==Action.OPEN;
        if(!core.idle()) return false;
        String old=journal.pending();
        long before;
        if(old==null){
            before=core.last();
            if(before<1 || core.open()==opening) return false;
            journal.save(action.name()+"/"+before);
            if(!core.idle() || core.last()!=before || core.open()==opening) return false;
            core.change(opening);
        }else{
            if(!old.startsWith(action.name()+"/")) return false;
            before=Long.parseLong(old.substring(old.indexOf('/')+1));
        }
        if(!core.idle() || core.open()!=opening || core.last()!=before+1
                || core.documentType()!=(opening?2:5) || core.last()!=before+1) return false;
        journal.save(null);
        return true;
    }
}
