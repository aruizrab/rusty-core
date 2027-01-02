"""Takes out one rule after the other and runs the tests that should notice."""
import subprocess,sys,re
R='/home/user/rusty-core/'
U='crates/pure/ue/src/'; S='crates/portable/setup/src/'
M=[
 ('silence own gnb',U+'silence.rs','''        if self.gnb == gnb {
            self.stop_connecting(ctx);''','''        if self.gnb == gnb {'''),
 ('signal',U+'silence.rs','''            self.listening = None;
            self.stop_connecting(ctx);''','''            self.listening = None;'''),
 ('T319',U+'silence.rs','''            self.not_resumed(ctx);
        } else''','''        } else'''),
 ('drops',U+'silence.rs','''            self.attempt.drops(self.gnb);
''',''),
 ('registering',U+'silence.rs','''                    phone.fail(registration, Failure::ConnectionLost, ctx)''','''                    { let _ = Failure::ConnectionLost; State::Registering(registration) }'''),
 ('postpone',U+'silence.rs','''                    registered.postpone_service(ctx);
''','''                    let _ = &mut registered;
'''),
 ('leaving',U+'silence.rs','''                State::Leaving(leaving) => gone(leaving.end(ctx), Departure::Wanted, ctx),''','''                State::Leaving(leaving) if false => gone(leaving.end(ctx), Departure::Wanted, ctx),'''),
 ('try_again signal',U+'silence.rs','''            self.find_cell(ctx);
            self.try_again(ctx);''','''            self.find_cell(ctx);'''),
 ('try_again other cell',U+'silence.rs','''            return;
        }
        self.try_again(ctx);''','''            return;
        }'''),
 ('busy sessions',U+'lib.rs','''registered.sessions.wait_for_answer() || registered.has_errands()''','''registered.has_errands()'''),
 ('busy errands',U+'lib.rs','''registered.sessions.wait_for_answer() || registered.has_errands()''','''registered.sessions.wait_for_answer()'''),
 ('busy retries',U+'lib.rs','''is_busy || !self.retries.is_empty()''','''is_busy'''),
 ('busy register',U+'lib.rs','''            state => self.will_register(state),
        };
        is_busy''','''            _ => false,
        };
        is_busy'''),
 ('goodbye begins',S+'timeline/mod.rs','''            EventKind::Reported(Event::Gnb(gnb::Event::SwitchingOff)) => event.id,
''',''),
 ('released',S+'between.rs','''                self.expected.loses_gnb(*phone, event.time);''','''                let _ = phone;'''),
 ('busy at the end',S+'outcome.rs','''phone.is_busy() && expected''','''false && expected'''),
 ('30 s',S+'outcome.rs','''phone.is_busy() && expected.absences.may_catch_up(id, now)''','''phone.is_busy() && expected.absences.had_one(id)'''),
 ('only busy',S+'outcome.rs','''phone.is_busy() && expected''','''true && expected'''),
 ('meets what is not done',S+'expected.rs','''            && contact.is_busy
''','''            && contact.is_busy && contact.reach == Reach::Near
'''),
 ('only if busy',S+'expected.rs','''            && contact.is_busy
''',''),
 ('core right before',S+'expected.rs','''        if changed.is_some_and(|&changed| self.settling.may_go_on(changed, now)) {
            self.interrupt(phone);
        }
    }

    /// The same''','''        let _ = changed;
    }

    /// The same'''),
 ('forgotten pings',S+'timeline/mod.rs','expected.absences.forgets_pings(phone, waiting, self.now);','let _ = waiting;'),
 ('off or on',S+'expected.rs','''        self.loses_gnb(phone, now);
        self.uncounted''','''        let _ = now; self.uncounted'''),
]
T=[['-p','rusty-core-ue','--test','silence','--test','barring','--test','rest'],['-p','rusty-core-setup','--lib','--test','orders_around_switching','--test','switching_gnbs','--test','failing_gnbs']]
want=sys.argv[1:]
for name,f,a,b in M:
    if want and name not in want: continue
    s=open(R+f).read(); n=s.count(a)
    if n!=1: print(name,'NOT FOUND',n); continue
    open(R+f,'w').write(s.replace(a,b))
    try:
        r=[]
        for t in T:
            p=subprocess.run(['cargo','test','--locked','--no-fail-fast',*t],cwd=R,capture_output=True,text=True)
            o=p.stdout+p.stderr
            if 'could not compile' in o: r.append('COMPILE '+(re.search(r'error.*\n.*',o)[0])); 
            r+=re.findall(r'test (\S+) \.\.\. FAILED',o)
    finally: open(R+f,'w').write(s)
    print(name,'->',r or 'NOTHING FAILS',flush=True)
