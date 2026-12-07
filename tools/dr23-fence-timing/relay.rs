
#[cfg(all(test,windows))]
mod dr23_fence_timing {
    use super::*;
    use crate::object::{This,S_OK,slot};

    #[test]
    fn relay_paths() {
        let host=host().expect("WARP host");
        host.settle(WHY_SYNC);
        let list=host.new_list().unwrap();
        list.close();
        let gate:ID3D12Fence=unsafe{host.device.CreateFence(0,D3D12_FENCE_FLAG_NONE).unwrap()};
        let mut title:This=std::ptr::null();
        assert_eq!(crate::fence::create(std::ptr::null(),0,0,&crate::fence::FENCE_IIDS[0],&mut title),S_OK);
        let mut value=0;
        let mut gate_value=0;
        for round in 0..5 {
            let began=std::time::Instant::now();
            for _ in 0..32 {
                gate_value+=1;
                unsafe{host.queue.Wait(&gate,gate_value).unwrap();}
                assert!(host.execute_own(&list)>0);
                for _ in 0..64 {
                    value+=1;
                    assert!(late_signal(title as usize,value));
                }
                unsafe{gate.Signal(gate_value).unwrap();}
                host.settle(WHY_SYNC);
            }
            let elapsed=began.elapsed().as_nanos();
            assert_eq!(crate::fence::completed(title),value);
            assert_eq!(unsafe{&*title}.owners(),1);
            assert!(unsafe{host.device.GetDeviceRemovedReason()}.is_ok());
            if round>0 {println!("DR23_FENCE_TIMING relay {elapsed}");}
        }
        assert_eq!(slot::<extern "system" fn(This)->u32>(title,0x10)(title),0);
    }
}
