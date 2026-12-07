
#[cfg(all(test, windows))]
mod dr23_fence_timing {
    use super::*;
    use crate::object::{S_OK,slot};

    #[test]
    fn queue_paths() {
        let mut queue=std::ptr::null();
        assert_eq!(super::super::create(std::ptr::null(),&super::super::QueueDesc {
            kind:0,priority:0,flags:0,nodes:0,
        },&super::super::QUEUE_IIDS[0],&mut queue),S_OK);
        let create=|| {
            let mut fence=std::ptr::null();
            assert_eq!(crate::fence::create(std::ptr::null(),0,0,&crate::fence::FENCE_IIDS[0],&mut fence),S_OK);
            fence
        };
        let gate=create();
        let target=create();
        let release=|object:This|slot::<extern "system" fn(This)->u32>(object,0x10)(object);
        let mut value=0;
        for kind in ["immediate","blocked","signal_only","met_wait_only"] {
            for round in 0..5 {
                drain();
                let began=Instant::now();
                for n in 0..32 {
                    if kind=="blocked" {
                        let needed=(round*32+n+1) as u64;
                        wait(queue,gate,needed);
                        for _ in 0..64 {
                            value+=1;
                            signal(queue,target,value);
                        }
                        crate::fence::signal(gate,needed);
                        drain();
                    } else {
                        for _ in 0..64 {
                            if kind!="met_wait_only" {
                                value+=1;
                                signal(queue,target,value);
                            }
                            if kind!="signal_only" {
                                wait(queue,target,value);
                            }
                        }
                        drain();
                    }
                }
                let elapsed=began.elapsed().as_nanos();
                assert_eq!(crate::fence::completed(target),value);
                assert_eq!(unsafe{&*target}.owners(),1);
                assert_eq!(unsafe{&*gate}.owners(),1);
                if round>0 {println!("DR23_FENCE_TIMING {kind} {elapsed}");}
            }
        }
        for object in [target,gate,queue] {assert_eq!(release(object),0);}
    }
}
