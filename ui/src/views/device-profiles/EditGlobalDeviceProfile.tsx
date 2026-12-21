import { useState, useEffect } from "react";
import { useNavigate, Link, useParams } from "react-router";

import { Space, Breadcrumb, Card, Button } from "antd";

import type {
  DeviceProfile,
  GetDeviceProfileResponse,
} from "@chirpstack/chirpstack-api-grpc-web/api/device_profile_pb";
import {
  GetDeviceProfileRequest,
  UpdateDeviceProfileRequest,
  DeleteDeviceProfileRequest,
} from "@chirpstack/chirpstack-api-grpc-web/api/device_profile_pb";

import DeviceProfileForm from "./DeviceProfileForm";
import DeviceProfileStore from "../../stores/DeviceProfileStore";
import SessionStore from "../../stores/SessionStore";
import DeleteConfirm from "../../components/DeleteConfirm";
import { useTitle } from "../helpers";
import PageHeader from "../../components/PageHeader";

function EditGlobalDeviceProfile() {
  const navigate = useNavigate();
  const [deviceProfile, setDeviceProfile] = useState<DeviceProfile | undefined>(undefined);
  const { deviceProfileId } = useParams();
  useTitle("Network Server", "Device Profiles", "Global", deviceProfile?.getName());

  useEffect(() => {
    const req = new GetDeviceProfileRequest();
    req.setId(deviceProfileId!);

    DeviceProfileStore.get(req, (resp: GetDeviceProfileResponse) => {
      setDeviceProfile(resp.getDeviceProfile());
    });
  }, [deviceProfileId]);

  const onFinish = (obj: DeviceProfile) => {
    const req = new UpdateDeviceProfileRequest();
    req.setDeviceProfile(obj);

    DeviceProfileStore.update(req, () => {
      void navigate("/device-profiles/global");
    });
  };

  const deleteDeviceProfile = () => {
    const req = new DeleteDeviceProfileRequest();
    req.setId(deviceProfileId!);

    DeviceProfileStore.delete(req, () => {
      void navigate("/device-profiles/global");
    });
  };

  const dp = deviceProfile;

  if (!dp) {
    return null;
  }

  const isAdmin = SessionStore.isAdmin();

  return (
    <Space orientation="vertical" style={{ width: "100%" }} size="large">
      <PageHeader
        breadcrumbRender={() => (
          <Breadcrumb
            items={[
              { title: "Network Server" },
              { title: "Device Profiles" },
              { title: <Link to="/device-profiles/global">Global</Link> },
              { title: dp.getName() },
            ]}
          />
        )}
        title={dp.getName()}
        subTitle={`device profile id: ${dp.getId()}`}
        extra={
          isAdmin
            ? [
                <DeleteConfirm
                  typ="device profile"
                  confirm={dp.getName()}
                  onConfirm={deleteDeviceProfile}
                  key="delete-device-profile"
                >
                  <Button danger type="primary">
                    Delete device profile
                  </Button>
                </DeleteConfirm>,
              ]
            : []
        }
      />
      <Card>
        <DeviceProfileForm initialValues={dp} disabled={!isAdmin} onFinish={onFinish} />
      </Card>
    </Space>
  );
}

export default EditGlobalDeviceProfile;
